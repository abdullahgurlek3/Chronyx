use chrono::DateTime;
use chronyx_core::{current_time_ns, ChronyxError, FieldValue, Result, TimestampNs};
use chronyx_storage::StorageEngine;
use serde::{Deserialize, Serialize};
use sqlparser::ast::{
    BinaryOperator, Expr, FunctionArg, FunctionArgExpr, FunctionArguments, GroupByExpr, Query,
    SelectItem, SetExpr, Statement, TableFactor, Value,
};
use sqlparser::dialect::GenericDialect;
use sqlparser::parser::Parser;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryResult {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<serde_json::Value>>,
    pub row_count: usize,
    pub execution_ms: f64,
}

#[derive(Debug, Clone)]
enum SelectProj {
    TimeBucket {
        alias: String,
        interval_ns: i64,
    },
    Tag {
        name: String,
        alias: String,
    },
    RawField {
        name: String,
        alias: String,
    },
    Aggregate {
        func: AggFunc,
        field: String,
        alias: String,
    },
    TimeCol {
        alias: String,
    },
    Wildcard,
}

#[derive(Debug, Clone, Copy)]
enum AggFunc {
    Count,
    Sum,
    Mean,
    Min,
    Max,
    First,
    Last,
}

impl AggFunc {
    fn from_name(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "count" => Some(Self::Count),
            "sum" => Some(Self::Sum),
            "mean" | "avg" => Some(Self::Mean),
            "min" => Some(Self::Min),
            "max" => Some(Self::Max),
            "first" => Some(Self::First),
            "last" => Some(Self::Last),
            _ => None,
        }
    }

    fn compute(&self, points: &[(TimestampNs, FieldValue)]) -> serde_json::Value {
        if points.is_empty() {
            return serde_json::Value::Null;
        }
        match self {
            Self::Count => serde_json::json!(points.len()),
            Self::First => field_to_json(&points[0].1),
            Self::Last => field_to_json(&points[points.len() - 1].1),
            Self::Sum => {
                let mut sum = 0.0;
                for (_, v) in points {
                    if let Some(n) = v.as_f64() {
                        sum += n;
                    }
                }
                serde_json::json!(sum)
            }
            Self::Mean => {
                let mut sum = 0.0;
                let mut cnt = 0usize;
                for (_, v) in points {
                    if let Some(n) = v.as_f64() {
                        sum += n;
                        cnt += 1;
                    }
                }
                if cnt == 0 {
                    serde_json::Value::Null
                } else {
                    serde_json::json!(sum / (cnt as f64))
                }
            }
            Self::Min => {
                let mut min_v: Option<f64> = None;
                for (_, v) in points {
                    if let Some(n) = v.as_f64() {
                        min_v = Some(min_v.map_or(n, |m| m.min(n)));
                    }
                }
                min_v.map_or(serde_json::Value::Null, |v| serde_json::json!(v))
            }
            Self::Max => {
                let mut max_v: Option<f64> = None;
                for (_, v) in points {
                    if let Some(n) = v.as_f64() {
                        max_v = Some(max_v.map_or(n, |m| m.max(n)));
                    }
                }
                max_v.map_or(serde_json::Value::Null, |v| serde_json::json!(v))
            }
        }
    }
}

fn field_to_json(v: &FieldValue) -> serde_json::Value {
    match v {
        FieldValue::Float(f) => serde_json::json!(f),
        FieldValue::Integer(i) => serde_json::json!(i),
        FieldValue::UInteger(u) => serde_json::json!(u),
        FieldValue::Boolean(b) => serde_json::json!(b),
        FieldValue::String(s) => serde_json::json!(s),
    }
}

pub fn execute_sql(engine: &StorageEngine, bucket: &str, sql: &str) -> Result<QueryResult> {
    let started = Instant::now();
    let dialect = GenericDialect {};
    let stmts = Parser::parse_sql(&dialect, sql)
        .map_err(|e| ChronyxError::InvalidQuery(format!("SQL parse error: {e}")))?;

    if stmts.len() != 1 {
        return Err(ChronyxError::InvalidQuery(
            "expected a single SQL SELECT statement".into(),
        ));
    }

    let Statement::Query(query) = &stmts[0] else {
        return Err(ChronyxError::InvalidQuery(
            "only SELECT queries are supported".into(),
        ));
    };

    execute_select_query(engine, bucket, query, started)
}

fn execute_select_query(
    engine: &StorageEngine,
    bucket: &str,
    query: &Query,
    started: Instant,
) -> Result<QueryResult> {
    let SetExpr::Select(select) = query.body.as_ref() else {
        return Err(ChronyxError::InvalidQuery(
            "only simple SELECT queries are supported".into(),
        ));
    };

    if select.from.len() != 1 {
        return Err(ChronyxError::InvalidQuery(
            "SELECT must specify exactly one measurement in FROM".into(),
        ));
    }
    let TableFactor::Table { name, .. } = &select.from[0].relation else {
        return Err(ChronyxError::InvalidQuery("invalid FROM target".into()));
    };
    let measurement = name.to_string().trim_matches('"').to_string();

    let now_ns = current_time_ns();
    let mut start_ns: TimestampNs = i64::MIN / 2;
    let mut end_ns: TimestampNs = i64::MAX / 2;
    let mut tag_filters: Vec<(String, String)> = Vec::new();

    if let Some(selection) = &select.selection {
        extract_predicates(
            selection,
            now_ns,
            &mut start_ns,
            &mut end_ns,
            &mut tag_filters,
        )?;
    }

    // Inspect schema so we know which identifiers are tags vs fields
    let schema = engine.bucket_schema(bucket)?;
    let meas_schema = schema.iter().find(|m| m.name == measurement);
    let known_tags: BTreeSet<String> = meas_schema
        .map(|m| m.tag_keys.iter().cloned().collect())
        .unwrap_or_default();
    let known_fields: Vec<String> = meas_schema
        .map(|m| m.field_keys.keys().cloned().collect())
        .unwrap_or_default();

    let mut projections = Vec::new();
    let mut needed_fields = BTreeSet::new();
    let mut has_agg = false;
    let mut bucket_interval_ns: Option<i64> = None;

    for item in &select.projection {
        match item {
            SelectItem::Wildcard(_) => {
                projections.push(SelectProj::Wildcard);
                for f in &known_fields {
                    needed_fields.insert(f.clone());
                }
            }
            SelectItem::UnnamedExpr(expr) => {
                let p = parse_projection_expr(expr, None, &known_tags)?;
                collect_proj_deps(&p, &mut needed_fields, &mut has_agg, &mut bucket_interval_ns);
                projections.push(p);
            }
            SelectItem::ExprWithAlias { expr, alias } => {
                let p = parse_projection_expr(expr, Some(alias.value.clone()), &known_tags)?;
                collect_proj_deps(&p, &mut needed_fields, &mut has_agg, &mut bucket_interval_ns);
                projections.push(p);
            }
            _ => {
                return Err(ChronyxError::InvalidQuery(
                    "unsupported SELECT projection item".into(),
                ));
            }
        }
    }

    let mut group_tags: Vec<String> = Vec::new();
    if let GroupByExpr::Expressions(exprs, _) = &select.group_by {
        for g in exprs {
            if let Expr::Identifier(ident) = g {
                if known_tags.contains(&ident.value) {
                    group_tags.push(ident.value.clone());
                }
            }
        }
    }

    let field_list: Vec<String> = needed_fields.into_iter().collect();
    let series_data = engine.query_series(
        bucket,
        &measurement,
        &tag_filters,
        &field_list,
        start_ns,
        end_ns,
    )?;

    let limit = query.limit.as_ref().and_then(|e| match e {
        Expr::Value(Value::Number(n, _)) => n.parse::<usize>().ok(),
        _ => None,
    });

    let (columns, mut rows) = if has_agg || bucket_interval_ns.is_some() {
        execute_aggregated(&projections, &series_data, bucket_interval_ns, &group_tags)
    } else {
        execute_raw(&projections, &series_data, &known_tags, &field_list)
    };

    if let Some(lim) = limit {
        rows.truncate(lim);
    }

    let row_count = rows.len();
    Ok(QueryResult {
        columns,
        rows,
        row_count,
        execution_ms: started.elapsed().as_secs_f64() * 1000.0,
    })
}

fn collect_proj_deps(
    p: &SelectProj,
    needed_fields: &mut BTreeSet<String>,
    has_agg: &mut bool,
    bucket_interval_ns: &mut Option<i64>,
) {
    match p {
        SelectProj::TimeBucket { interval_ns, .. } => {
            *bucket_interval_ns = Some(*interval_ns);
        }
        SelectProj::RawField { name, .. } => {
            needed_fields.insert(name.clone());
        }
        SelectProj::Aggregate { field, .. } => {
            *has_agg = true;
            needed_fields.insert(field.clone());
        }
        _ => {}
    }
}

fn execute_raw(
    projections: &[SelectProj],
    series_data: &[(
        chronyx_core::SeriesKey,
        BTreeMap<String, Vec<(TimestampNs, FieldValue)>>,
    )],
    known_tags: &BTreeSet<String>,
    field_list: &[String],
) -> (Vec<String>, Vec<Vec<serde_json::Value>>) {
    let mut columns = Vec::new();
    let mut expand_wildcard = false;
    for p in projections {
        match p {
            SelectProj::Wildcard => {
                expand_wildcard = true;
            }
            SelectProj::TimeCol { alias } => columns.push(alias.clone()),
            SelectProj::Tag { alias, .. } => columns.push(alias.clone()),
            SelectProj::RawField { alias, .. } => columns.push(alias.clone()),
            _ => {}
        }
    }
    if expand_wildcard {
        columns.clear();
        columns.push("time".to_string());
        for t in known_tags {
            columns.push(t.clone());
        }
        for f in field_list {
            columns.push(f.clone());
        }
    }

    let mut rows: Vec<(TimestampNs, Vec<serde_json::Value>)> = Vec::new();
    for (sk, f_map) in series_data {
        let mut by_ts: BTreeMap<TimestampNs, BTreeMap<String, FieldValue>> = BTreeMap::new();
        for (fname, pts) in f_map {
            for (ts, val) in pts {
                by_ts
                    .entry(*ts)
                    .or_default()
                    .insert(fname.clone(), val.clone());
            }
        }
        for (ts, fvals) in by_ts {
            let mut row = Vec::new();
            if expand_wildcard {
                row.push(serde_json::json!(ts));
                for t in known_tags {
                    row.push(
                        sk.tags
                            .get(t)
                            .map_or(serde_json::Value::Null, |v| serde_json::json!(v)),
                    );
                }
                for f in field_list {
                    row.push(
                        fvals
                            .get(f)
                            .map_or(serde_json::Value::Null, field_to_json),
                    );
                }
            } else {
                for p in projections {
                    match p {
                        SelectProj::TimeCol { .. } => row.push(serde_json::json!(ts)),
                        SelectProj::Tag { name, .. } => row.push(
                            sk.tags
                                .get(name)
                                .map_or(serde_json::Value::Null, |v| serde_json::json!(v)),
                        ),
                        SelectProj::RawField { name, .. } => row.push(
                            fvals
                                .get(name)
                                .map_or(serde_json::Value::Null, field_to_json),
                        ),
                        _ => {}
                    }
                }
            }
            rows.push((ts, row));
        }
    }

    rows.sort_by_key(|(ts, _)| *ts);
    (columns, rows.into_iter().map(|(_, r)| r).collect())
}

fn execute_aggregated(
    projections: &[SelectProj],
    series_data: &[(
        chronyx_core::SeriesKey,
        BTreeMap<String, Vec<(TimestampNs, FieldValue)>>,
    )],
    bucket_interval_ns: Option<i64>,
    group_tags: &[String],
) -> (Vec<String>, Vec<Vec<serde_json::Value>>) {
    let columns: Vec<String> = projections
        .iter()
        .filter_map(|p| match p {
            SelectProj::TimeBucket { alias, .. }
            | SelectProj::Tag { alias, .. }
            | SelectProj::Aggregate { alias, .. } => Some(alias.clone()),
            _ => None,
        })
        .collect();

    // Group key: (bucket_ts, Vec<tag_val>) -> field_name -> Vec<(ts, val)>
    type GroupKey = (i64, Vec<String>);
    let mut groups: BTreeMap<GroupKey, BTreeMap<String, Vec<(TimestampNs, FieldValue)>>> =
        BTreeMap::new();

    for (sk, f_map) in series_data {
        let tag_vals: Vec<String> = group_tags
            .iter()
            .map(|t| sk.tags.get(t).cloned().unwrap_or_default())
            .collect();

        for (fname, pts) in f_map {
            for (ts, val) in pts {
                let bucket_ts = match bucket_interval_ns {
                    Some(interval) if interval > 0 => ts.div_euclid(interval) * interval,
                    _ => 0,
                };
                let gkey = (bucket_ts, tag_vals.clone());
                groups
                    .entry(gkey)
                    .or_default()
                    .entry(fname.clone())
                    .or_default()
                    .push((*ts, val.clone()));
            }
        }
    }

    let mut rows = Vec::with_capacity(groups.len());
    for ((bucket_ts, tag_vals), mut field_pts) in groups {
        for pts in field_pts.values_mut() {
            pts.sort_by_key(|(t, _)| *t);
        }
        let mut row = Vec::with_capacity(columns.len());
        for p in projections {
            match p {
                SelectProj::TimeBucket { .. } => row.push(serde_json::json!(bucket_ts)),
                SelectProj::Tag { name, .. } => {
                    if let Some(pos) = group_tags.iter().position(|t| t == name) {
                        row.push(serde_json::json!(tag_vals[pos]));
                    } else {
                        row.push(serde_json::Value::Null);
                    }
                }
                SelectProj::Aggregate { func, field, .. } => {
                    let val = field_pts
                        .get(field)
                        .map_or(serde_json::Value::Null, |pts| func.compute(pts));
                    row.push(val);
                }
                _ => {}
            }
        }
        rows.push(row);
    }

    (columns, rows)
}

fn parse_projection_expr(
    expr: &Expr,
    alias: Option<String>,
    known_tags: &BTreeSet<String>,
) -> Result<SelectProj> {
    match expr {
        Expr::Identifier(ident) => {
            let name = ident.value.clone();
            let al = alias.unwrap_or_else(|| name.clone());
            if name.eq_ignore_ascii_case("time") {
                Ok(SelectProj::TimeCol { alias: al })
            } else if known_tags.contains(&name) {
                Ok(SelectProj::Tag { name, alias: al })
            } else {
                Ok(SelectProj::RawField { name, alias: al })
            }
        }
        Expr::Function(func) => {
            let fname = func.name.to_string().to_ascii_lowercase();
            let args = match &func.args {
                FunctionArguments::List(list) => &list.args,
                _ => {
                    return Err(ChronyxError::InvalidQuery(format!(
                        "unsupported function args in {fname}"
                    )))
                }
            };

            if fname == "time_bucket" || fname == "date_bin" {
                let interval_str = args
                    .first()
                    .and_then(extract_string_arg)
                    .ok_or_else(|| {
                        ChronyxError::InvalidQuery("time_bucket requires an interval string".into())
                    })?;
                let interval_ns = parse_duration_ns(&interval_str)?;
                return Ok(SelectProj::TimeBucket {
                    alias: alias.unwrap_or_else(|| "bucket".to_string()),
                    interval_ns,
                });
            }

            let agg = AggFunc::from_name(&fname).ok_or_else(|| {
                ChronyxError::InvalidQuery(format!("unknown function: {fname}"))
            })?;
            let field = args
                .first()
                .and_then(extract_ident_arg)
                .ok_or_else(|| {
                    ChronyxError::InvalidQuery(format!("{fname} requires a field identifier"))
                })?;
            Ok(SelectProj::Aggregate {
                func: agg,
                alias: alias.unwrap_or_else(|| format!("{fname}_{field}")),
                field,
            })
        }
        _ => Err(ChronyxError::InvalidQuery(format!(
            "unsupported SELECT expression: {expr}"
        ))),
    }
}

fn extract_string_arg(arg: &FunctionArg) -> Option<String> {
    if let FunctionArg::Unnamed(FunctionArgExpr::Expr(Expr::Value(Value::SingleQuotedString(s)))) =
        arg
    {
        Some(s.clone())
    } else {
        None
    }
}

fn extract_ident_arg(arg: &FunctionArg) -> Option<String> {
    if let FunctionArg::Unnamed(FunctionArgExpr::Expr(Expr::Identifier(ident))) = arg {
        Some(ident.value.clone())
    } else {
        None
    }
}

fn extract_predicates(
    expr: &Expr,
    now_ns: i64,
    start_ns: &mut i64,
    end_ns: &mut i64,
    tag_filters: &mut Vec<(String, String)>,
) -> Result<()> {
    match expr {
        Expr::BinaryOp { left, op, right } => match op {
            BinaryOperator::And => {
                extract_predicates(left, now_ns, start_ns, end_ns, tag_filters)?;
                extract_predicates(right, now_ns, start_ns, end_ns, tag_filters)?;
            }
            BinaryOperator::Eq => {
                if let (Expr::Identifier(col), Expr::Value(Value::SingleQuotedString(val))) =
                    (left.as_ref(), right.as_ref())
                {
                    if col.value.eq_ignore_ascii_case("time") {
                        let ts = parse_time_str(val)?;
                        *start_ns = (*start_ns).max(ts);
                        *end_ns = (*end_ns).min(ts);
                    } else {
                        tag_filters.push((col.value.clone(), val.clone()));
                    }
                }
            }
            BinaryOperator::GtEq | BinaryOperator::Gt => {
                if let Expr::Identifier(col) = left.as_ref() {
                    if col.value.eq_ignore_ascii_case("time") {
                        let ts = eval_time_expr(right, now_ns)?;
                        let bound = if *op == BinaryOperator::Gt {
                            ts.saturating_add(1)
                        } else {
                            ts
                        };
                        *start_ns = (*start_ns).max(bound);
                    }
                }
            }
            BinaryOperator::LtEq | BinaryOperator::Lt => {
                if let Expr::Identifier(col) = left.as_ref() {
                    if col.value.eq_ignore_ascii_case("time") {
                        let ts = eval_time_expr(right, now_ns)?;
                        let bound = if *op == BinaryOperator::Lt {
                            ts.saturating_sub(1)
                        } else {
                            ts
                        };
                        *end_ns = (*end_ns).min(bound);
                    }
                }
            }
            _ => {}
        },
        Expr::Nested(inner) => {
            extract_predicates(inner, now_ns, start_ns, end_ns, tag_filters)?;
        }
        _ => {}
    }
    Ok(())
}

fn eval_time_expr(expr: &Expr, now_ns: i64) -> Result<i64> {
    match expr {
        Expr::Value(Value::Number(n, _)) => n
            .parse::<i64>()
            .map_err(|_| ChronyxError::InvalidQuery(format!("invalid timestamp: {n}"))),
        Expr::Value(Value::SingleQuotedString(s)) => parse_time_str(s),
        Expr::Function(f) if f.name.to_string().eq_ignore_ascii_case("now") => Ok(now_ns),
        Expr::BinaryOp { left, op, right } => {
            let l = eval_time_expr(left, now_ns)?;
            let r = eval_interval_expr(right)?;
            match op {
                BinaryOperator::Minus => Ok(l.saturating_sub(r)),
                BinaryOperator::Plus => Ok(l.saturating_add(r)),
                _ => Err(ChronyxError::InvalidQuery(
                    "unsupported operator in time expression".into(),
                )),
            }
        }
        _ => Err(ChronyxError::InvalidQuery(format!(
            "unsupported time expression: {expr}"
        ))),
    }
}

fn eval_interval_expr(expr: &Expr) -> Result<i64> {
    match expr {
        Expr::Interval(iv) => {
            if let Expr::Value(Value::SingleQuotedString(s)) = iv.value.as_ref() {
                parse_duration_ns(s)
            } else {
                Err(ChronyxError::InvalidQuery("invalid INTERVAL literal".into()))
            }
        }
        Expr::Value(Value::SingleQuotedString(s)) => parse_duration_ns(s),
        _ => Err(ChronyxError::InvalidQuery("expected INTERVAL".into())),
    }
}

fn parse_time_str(s: &str) -> Result<i64> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Ok(dt.timestamp_nanos_opt().unwrap_or(0));
    }
    s.parse::<i64>()
        .map_err(|_| ChronyxError::InvalidQuery(format!("invalid timestamp string: {s}")))
}

pub fn parse_duration_ns(s: &str) -> Result<i64> {
    let s = s.trim();
    let split = s
        .find(|c: char| !c.is_ascii_digit())
        .ok_or_else(|| ChronyxError::InvalidQuery(format!("missing unit in duration '{s}'")))?;
    let num: i64 = s[..split]
        .parse()
        .map_err(|_| ChronyxError::InvalidQuery(format!("invalid duration number in '{s}'")))?;
    let unit = s[split..].trim();
    let mult: i64 = match unit {
        "ns" => 1,
        "us" => 1_000,
        "ms" => 1_000_000,
        "s" => 1_000_000_000,
        "m" => 60 * 1_000_000_000,
        "h" => 3_600 * 1_000_000_000,
        "d" => 86_400 * 1_000_000_000,
        _ => {
            return Err(ChronyxError::InvalidQuery(format!(
                "unsupported duration unit '{unit}'"
            )))
        }
    };
    Ok(num.saturating_mul(mult))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chronyx_core::{parse_line_protocol, ChronyxConfig, Precision};
    use tempfile::TempDir;

    #[test]
    fn test_sql_time_bucket_query() {
        let dir = TempDir::new().unwrap();
        let mut cfg = ChronyxConfig::default();
        cfg.storage.data_dir = dir.path().to_string_lossy().to_string();
        let engine = StorageEngine::open(cfg).unwrap();
        engine.create_bucket("metrics", 30).unwrap();

        let lp = "\
cpu,host=a,region=us usage=10.0 1700000000000000000
cpu,host=a,region=us usage=30.0 1700000060000000000
cpu,host=b,region=eu usage=90.0 1700000060000000000
";
        let pts = parse_line_protocol(lp, Precision::Nanoseconds).unwrap();
        engine.write_points("metrics", &pts).unwrap();

        let res = execute_sql(
            &engine,
            "metrics",
            "SELECT time_bucket('5m', time) AS bucket, host, mean(usage) AS avg_cpu FROM cpu WHERE region = 'us' GROUP BY bucket, host",
        )
        .unwrap();
        assert_eq!(res.columns, vec!["bucket", "host", "avg_cpu"]);
        assert_eq!(res.row_count, 1);
        assert_eq!(res.rows[0][1], serde_json::json!("a"));
        assert_eq!(res.rows[0][2], serde_json::json!(20.0));
    }
}
