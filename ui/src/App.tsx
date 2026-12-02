import React, { useEffect, useState } from 'react';
import {
  Activity,
  Database,
  FileUp,
  KeyRound,
  LayoutDashboard,
  Play,
  Plus,
  RefreshCw,
  Terminal,
  Trash2,
  Clock,
} from 'lucide-react';

type Tab = 'overview' | 'explorer' | 'write' | 'buckets' | 'tasks' | 'tokens' | 'telemetry';

interface Bucket {
  id: string;
  name: string;
  retention_days: number;
  shard_duration_hours: number;
}

interface Stats {
  points_written: number;
  batches_written: number;
  queries_executed: number;
  flushes_completed: number;
  compactions_completed: number;
  total_series: number;
  total_shards: number;
  total_disk_bytes: number;
}

interface QueryResult {
  columns: string[];
  rows: unknown[][];
  row_count: number;
  execution_ms: number;
}

interface SchemaMeasurement {
  name: string;
  tag_keys: string[];
  field_keys: Record<string, string>;
}

export default function App() {
  const [tab, setTab] = useState<Tab>('overview');
  const [token, setToken] = useState<string>(() => localStorage.getItem('chronyx_token') || '');
  const [authNeeded, setAuthNeeded] = useState(false);
  const [stats, setStats] = useState<Stats | null>(null);
  const [buckets, setBuckets] = useState<Bucket[]>([]);
  const [selectedBucket, setSelectedBucket] = useState<string>('');
  const [schema, setSchema] = useState<SchemaMeasurement[]>([]);
  const [sql, setSql] = useState<string>("SELECT time_bucket('1m', time) AS bucket, mean(usage_user) AS avg_cpu FROM cpu GROUP BY bucket");
  const [queryRes, setQueryRes] = useState<QueryResult | null>(null);
  const [queryErr, setQueryErr] = useState<string>('');
  const [lpText, setLpText] = useState<string>('cpu,host=server01,region=us-east usage_user=42.5,cores=8i');
  const [precision, setPrecision] = useState<'ns' | 'us' | 'ms' | 's'>('ns');
  const [writeMsg, setWriteMsg] = useState<string>('');
  const [newBucketName, setNewBucketName] = useState('');
  const [newBucketRet, setNewBucketRet] = useState(30);
  const [metricsRaw, setMetricsRaw] = useState('');

  const apiFetch = async (url: string, init?: RequestInit) => {
    const headers = new Headers(init?.headers);
    if (token) headers.set('Authorization', `Token ${token}`);
    const res = await fetch(url, { ...init, headers });
    if (res.status === 401) setAuthNeeded(true);
    return res;
  };

  const loadCore = async () => {
    const authRes = await apiFetch('/api/v2/auth/status');
    if (authRes.ok) {
      const a = await authRes.json();
      setAuthNeeded(a.auth_enabled && !a.authenticated);
      if (a.auth_enabled && !a.authenticated) return;
    }
    const [stRes, bRes] = await Promise.all([apiFetch('/api/v2/stats'), apiFetch('/api/v2/buckets')]);
    if (stRes.ok) setStats(await stRes.json());
    if (bRes.ok) {
      const list: Bucket[] = await bRes.json();
      setBuckets(list);
      if (!selectedBucket && list.length > 0) setSelectedBucket(list[0].name);
    }
  };

  useEffect(() => {
    loadCore();
  }, [token]);

  useEffect(() => {
    if (!selectedBucket) return;
    apiFetch(`/api/v2/buckets/${encodeURIComponent(selectedBucket)}/schema`)
      .then((r) => (r.ok ? r.json() : []))
      .then(setSchema)
      .catch(() => {});
  }, [selectedBucket, token]);

  const runQuery = async () => {
    setQueryErr('');
    if (!selectedBucket) return setQueryErr('Select or create a bucket first.');
    const res = await apiFetch('/api/v2/query', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ bucket: selectedBucket, query: sql }),
    });
    if (!res.ok) {
      setQueryErr(await res.text());
      return;
    }
    setQueryRes(await res.json());
  };

  const writePoints = async () => {
    setWriteMsg('');
    if (!selectedBucket) return setWriteMsg('Error: select a bucket first.');
    const res = await apiFetch(`/api/v2/write?bucket=${encodeURIComponent(selectedBucket)}&precision=${precision}`, {
      method: 'POST',
      body: lpText,
    });
    if (res.ok) {
      setWriteMsg('Points written successfully.');
      loadCore();
    } else {
      setWriteMsg(`Error: ${await res.text()}`);
    }
  };

  const createBucket = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!newBucketName.trim()) return;
    const res = await apiFetch('/api/v2/buckets', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name: newBucketName.trim(), retention_days: Number(newBucketRet) }),
    });
    if (res.ok) {
      setNewBucketName('');
      loadCore();
    }
  };

  const deleteBucket = async (name: string) => {
    await apiFetch(`/api/v2/buckets/${encodeURIComponent(name)}`, { method: 'DELETE' });
    if (selectedBucket === name) setSelectedBucket('');
    loadCore();
  };

  const loadMetrics = async () => {
    const res = await apiFetch('/metrics');
    if (res.ok) setMetricsRaw(await res.text());
  };

  if (authNeeded) {
    return (
      <div className="min-h-screen flex items-center justify-center bg-slate-950 p-6">
        <div className="w-full max-w-md rounded-xl border border-slate-800 bg-slate-900 p-6 space-y-4">
          <h1 className="text-xl font-semibold text-cyan-400">Chronyx Sign In</h1>
          <p className="text-sm text-slate-400">Enter an API Bearer token to access this instance.</p>
          <input
            type="password"
            className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-2 text-sm"
            placeholder="chrx_..."
            value={token}
            onChange={(e) => {
              localStorage.setItem('chronyx_token', e.target.value);
              setToken(e.target.value);
            }}
          />
          <button
            onClick={loadCore}
            className="w-full rounded-lg bg-cyan-500 px-4 py-2 text-sm font-medium text-slate-950 hover:bg-cyan-400"
          >
            Connect
          </button>
        </div>
      </div>
    );
  }

  const navItems: { id: Tab; label: string; icon: React.ReactNode }[] = [
    { id: 'overview', label: 'Overview', icon: <LayoutDashboard size={16} /> },
    { id: 'explorer', label: 'Data Explorer', icon: <Terminal size={16} /> },
    { id: 'write', label: 'Write Data', icon: <FileUp size={16} /> },
    { id: 'buckets', label: 'Buckets', icon: <Database size={16} /> },
    { id: 'tasks', label: 'Tasks', icon: <Clock size={16} /> },
    { id: 'tokens', label: 'Tokens', icon: <KeyRound size={16} /> },
    { id: 'telemetry', label: 'Telemetry', icon: <Activity size={16} /> },
  ];

  return (
    <div className="min-h-screen flex bg-slate-950 text-slate-100">
      <aside className="w-56 border-r border-slate-800 bg-slate-900/60 p-4 flex flex-col gap-2">
        <div className="px-2 py-2 text-lg font-bold tracking-tight text-cyan-400">Chronyx</div>
        {navItems.map((item) => (
          <button
            key={item.id}
            onClick={() => {
              setTab(item.id);
              if (item.id === 'telemetry') loadMetrics();
            }}
            className={`flex items-center gap-2.5 rounded-lg px-3 py-2 text-sm transition ${
              tab === item.id
                ? 'bg-cyan-500/15 text-cyan-300 font-medium'
                : 'text-slate-400 hover:bg-slate-800/60 hover:text-slate-200'
            }`}
          >
            {item.icon}
            {item.label}
          </button>
        ))}
      </aside>

      <main className="flex-1 p-6 overflow-auto space-y-6">
        <header className="flex items-center justify-between border-b border-slate-800 pb-4">
          <div className="flex items-center gap-3">
            <span className="text-sm text-slate-400">Active Bucket:</span>
            <select
              value={selectedBucket}
              onChange={(e) => setSelectedBucket(e.target.value)}
              className="rounded-md border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm"
            >
              {buckets.length === 0 && <option value="">(none)</option>}
              {buckets.map((b) => (
                <option key={b.id} value={b.name}>{b.name}</option>
              ))}
            </select>
          </div>
          <button
            onClick={loadCore}
            className="flex items-center gap-1.5 rounded-md border border-slate-700 px-3 py-1.5 text-xs text-slate-300 hover:bg-slate-800"
          >
            <RefreshCw size={14} /> Refresh
          </button>
        </header>

        {tab === 'overview' && (
          <div className="space-y-6">
            <div className="grid grid-cols-2 md:grid-cols-4 gap-4">
              {[
                ['Points Written', stats?.points_written ?? 0],
                ['Queries Executed', stats?.queries_executed ?? 0],
                ['Active Series', stats?.total_series ?? 0],
                ['Active Shards', stats?.total_shards ?? 0],
              ].map(([label, val]) => (
                <div key={String(label)} className="rounded-xl border border-slate-800 bg-slate-900 p-4">
                  <div className="text-xs text-slate-400">{label}</div>
                  <div className="mt-1 text-2xl font-semibold text-slate-100">{val}</div>
                </div>
              ))}
            </div>
            <div className="rounded-xl border border-slate-800 bg-slate-900 p-4 space-y-2">
              <div className="text-sm font-medium text-slate-200">Quick Start — Line Protocol</div>
              <pre className="rounded-lg bg-slate-950 p-3 text-xs text-cyan-300 overflow-x-auto">
{`curl -X POST "http://localhost:8086/api/v2/write?bucket=${selectedBucket || 'metrics'}&precision=ns" \\
  --data-binary 'cpu,host=web01 usage_user=42.5'`}</pre>
            </div>
          </div>
        )}

        {tab === 'explorer' && (
          <div className="grid grid-cols-1 lg:grid-cols-4 gap-4">
            <div className="rounded-xl border border-slate-800 bg-slate-900 p-4 space-y-3">
              <div className="text-xs font-semibold uppercase tracking-wider text-slate-400">Schema</div>
              {schema.length === 0 ? (
                <div className="text-xs text-slate-500">No measurements yet.</div>
              ) : (
                schema.map((m) => (
                  <div key={m.name} className="space-y-1">
                    <button
                      onClick={() => setSql(`SELECT * FROM ${m.name} LIMIT 100`)}
                      className="text-sm font-medium text-cyan-400 hover:underline"
                    >
                      {m.name}
                    </button>
                    <div className="pl-2 text-xs text-slate-400">Tags: {m.tag_keys.join(', ') || '—'}</div>
                    <div className="pl-2 text-xs text-slate-500">
                      Fields: {Object.keys(m.field_keys).join(', ')}
                    </div>
                  </div>
                ))
              )}
            </div>
            <div className="lg:col-span-3 space-y-4">
              <div className="rounded-xl border border-slate-800 bg-slate-900 p-4 space-y-3">
                <textarea
                  rows={4}
                  value={sql}
                  onChange={(e) => setSql(e.target.value)}
                  onKeyDown={(e) => {
                    if ((e.metaKey || e.ctrlKey) && e.key === 'Enter') runQuery();
                  }}
                  className="w-full rounded-lg border border-slate-700 bg-slate-950 p-3 font-mono text-sm"
                />
                <div className="flex items-center justify-between">
                  <span className="text-xs text-slate-500">Cmd/Ctrl + Enter to run</span>
                  <button
                    onClick={runQuery}
                    className="flex items-center gap-1.5 rounded-lg bg-cyan-500 px-4 py-1.5 text-sm font-medium text-slate-950 hover:bg-cyan-400"
                  >
                    <Play size={14} /> Run Query
                  </button>
                </div>
                {queryErr && <div className="text-xs text-rose-400">{queryErr}</div>}
              </div>

              {queryRes && (
                <div className="rounded-xl border border-slate-800 bg-slate-900 p-4 space-y-2 overflow-x-auto">
                  <div className="text-xs text-slate-400">
                    {queryRes.row_count} rows in {queryRes.execution_ms.toFixed(2)} ms
                  </div>
                  <table className="w-full text-left text-xs">
                    <thead>
                      <tr className="border-b border-slate-800 text-slate-400">
                        {queryRes.columns.map((c) => (
                          <th key={c} className="py-2 pr-4">{c}</th>
                        ))}
                      </tr>
                    </thead>
                    <tbody>
                      {queryRes.rows.map((r, i) => (
                        <tr key={i} className="border-b border-slate-800/50">
                          {r.map((cell, j) => (
                            <td key={j} className="py-1.5 pr-4 font-mono">{String(cell)}</td>
                          ))}
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </div>
          </div>
        )}

        {tab === 'write' && (
          <div className="rounded-xl border border-slate-800 bg-slate-900 p-4 space-y-4">
            <div className="flex items-center justify-between">
              <h2 className="text-sm font-semibold">Line Protocol Workbench</h2>
              <select
                value={precision}
                onChange={(e) => setPrecision(e.target.value as 'ns' | 'us' | 'ms' | 's')}
                className="rounded-md border border-slate-700 bg-slate-950 px-2 py-1 text-xs"
              >
                <option value="ns">Nanoseconds (ns)</option>
                <option value="us">Microseconds (us)</option>
                <option value="ms">Milliseconds (ms)</option>
                <option value="s">Seconds (s)</option>
              </select>
            </div>
            <textarea
              rows={8}
              value={lpText}
              onChange={(e) => setLpText(e.target.value)}
              className="w-full rounded-lg border border-slate-700 bg-slate-950 p-3 font-mono text-sm"
            />
            <div className="flex items-center gap-4">
              <button
                onClick={writePoints}
                className="rounded-lg bg-cyan-500 px-4 py-2 text-sm font-medium text-slate-950 hover:bg-cyan-400"
              >
                Write Points
              </button>
              {writeMsg && <span className="text-xs text-slate-300">{writeMsg}</span>}
            </div>
          </div>
        )}

        {tab === 'buckets' && (
          <div className="space-y-4">
            <form onSubmit={createBucket} className="flex gap-2">
              <input
                value={newBucketName}
                onChange={(e) => setNewBucketName(e.target.value)}
                placeholder="Bucket name"
                className="rounded-lg border border-slate-700 bg-slate-900 px-3 py-2 text-sm"
              />
              <input
                type="number"
                value={newBucketRet}
                onChange={(e) => setNewBucketRet(Number(e.target.value))}
                placeholder="Retention days"
                className="w-36 rounded-lg border border-slate-700 bg-slate-900 px-3 py-2 text-sm"
              />
              <button className="flex items-center gap-1 rounded-lg bg-cyan-500 px-4 py-2 text-sm font-medium text-slate-950">
                <Plus size={14} /> Create Bucket
              </button>
            </form>
            <div className="rounded-xl border border-slate-800 bg-slate-900 divide-y divide-slate-800">
              {buckets.map((b) => (
                <div key={b.id} className="flex items-center justify-between p-4">
                  <div>
                    <div className="font-medium">{b.name}</div>
                    <div className="text-xs text-slate-400">
                      Retention: {b.retention_days === 0 ? 'Infinite' : `${b.retention_days} days`} · Shard: {b.shard_duration_hours}h
                    </div>
                  </div>
                  <button
                    onClick={() => deleteBucket(b.name)}
                    className="text-rose-400 hover:text-rose-300"
                    title="Delete bucket"
                  >
                    <Trash2 size={16} />
                  </button>
                </div>
              ))}
            </div>
          </div>
        )}

        {tab === 'tasks' && (
          <div className="rounded-xl border border-slate-800 bg-slate-900 p-4 text-sm text-slate-400">
            Scheduled downsampling tasks API: <code>GET/POST /api/v2/tasks</code>.
          </div>
        )}

        {tab === 'tokens' && (
          <div className="rounded-xl border border-slate-800 bg-slate-900 p-4 text-sm text-slate-400">
            Scoped API token management endpoint: <code>GET/POST /api/v2/tokens</code>.
          </div>
        )}

        {tab === 'telemetry' && (
          <div className="rounded-xl border border-slate-800 bg-slate-900 p-4">
            <pre className="text-xs font-mono text-emerald-300 whitespace-pre-wrap">{metricsRaw || 'Loading...'}</pre>
          </div>
        )}
      </main>
    </div>
  );
}
