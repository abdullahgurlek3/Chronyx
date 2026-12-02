use chronyx_core::ChronyxConfig;
use chronyx_storage::TsmReader;
use clap::{Parser, Subcommand};
use std::io::{self, BufRead, Write};
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "chronyx", version, about = "Chronyx Time-Series Database")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Start the Chronyx database server and embedded Web GUI
    Server {
        /// Path to chronyx.toml configuration file
        #[arg(long, short)]
        config: Option<PathBuf>,
    },
    /// Interactive SQL query REPL against a running Chronyx server
    Cli {
        #[arg(long, default_value = "http://127.0.0.1:8086")]
        url: String,
        #[arg(long, default_value = "metrics")]
        bucket: String,
        #[arg(long)]
        token: Option<String>,
    },
    /// Inspect a TSM file's blocks, series count, and time range
    Inspect {
        /// Path to the .tsm file
        file: PathBuf,
    },
    /// Check server readiness via /health
    Healthcheck {
        #[arg(long, default_value = "http://127.0.0.1:8086/health")]
        url: String,
    },
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "chronyx=info,tower_http=info".into()),
        )
        .init();

    let cli = Cli::parse();
    match cli.command {
        Commands::Server { config } => {
            let cfg = ChronyxConfig::load(config.as_deref())?;
            chronyx_server::serve(cfg).await?;
        }
        Commands::Cli { url, bucket, token } => {
            run_repl(&url, &bucket, token.as_deref()).await?;
        }
        Commands::Inspect { file } => {
            let reader = TsmReader::open(&file)?;
            let summary = reader.summary(&file);
            println!("{}", serde_json::to_string_pretty(&summary)?);
        }
        Commands::Healthcheck { url } => {
            let resp = reqwest::get(&url).await?;
            if resp.status().is_success() {
                println!("ok");
            } else {
                eprintln!("unhealthy: {}", resp.status());
                std::process::exit(1);
            }
        }
    }
    Ok(())
}

async fn run_repl(
    base_url: &str,
    bucket: &str,
    token: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
    let client = reqwest::Client::new();
    let endpoint = format!("{}/api/v2/query", base_url.trim_end_matches('/'));
    println!("Chronyx REPL connected to {base_url} (bucket: {bucket}). Type 'exit' to quit.");

    let stdin = io::stdin();
    let mut stdout = io::stdout();
    for line in stdin.lock().lines() {
        print!("chronyx> ");
        stdout.flush()?;
        let q = line?.trim().to_string();
        if q.is_empty() {
            continue;
        }
        if q.eq_ignore_ascii_case("exit") || q.eq_ignore_ascii_case("quit") {
            break;
        }
        let mut req = client.post(&endpoint).json(&serde_json::json!({
            "bucket": bucket,
            "query": q,
        }));
        if let Some(t) = token {
            req = req.header("Authorization", format!("Token {t}"));
        }
        let resp = req.send().await?;
        let text = resp.text().await?;
        println!("{text}");
    }
    Ok(())
}
