import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import "../../css/app.css";

const fmtSize = (b) => {
  const units = ["B", "KB", "MB", "GB", "TB"];
  let n = b || 0, i = 0;
  while (n >= 1024 && i < 4) { n /= 1024; i++; }
  return `${n.toFixed(i > 2 ? 2 : i ? 1 : 0)} ${units[i]}`;
};
const fmtDate = (unix) => {
  if (!unix) return "";
  const d = new Date(unix * 1000);
  const hm = d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  const days = Math.floor((new Date(new Date().toDateString()) - new Date(d.toDateString())) / 86400000);
  if (days === 0) return `Today ${hm}`;
  if (days === 1) return `Yesterday ${hm}`;
  return d.toLocaleDateString([], { day: "2-digit", month: "short" });
};
const fmtLeft = (bytes, rate) => {
  if (!rate || !bytes) return "";
  const s = Math.round(bytes / rate);
  if (s < 60) return `${s} s left`;
  if (s < 3600) return `${Math.round(s / 60)} min left`;
  return `${Math.floor(s / 3600)} h ${Math.round((s % 3600) / 60)} min left`;
};
const busy = (j) => j.status !== "done" && j.status !== "failed";
const percent = (j) => (j.total ? Math.min(100, Math.round(((j.total - j.remaining) / j.total) * 100)) : 0);
const fullLink = (j) => window.location.origin + j.link;

// The key stays in this tab only: gone when the tab is closed.
const remembered = () => { try { return sessionStorage.getItem("key") || ""; } catch { return ""; } };
const remember = (key) => { try { key ? sessionStorage.setItem("key", key) : sessionStorage.removeItem("key"); } catch { /* private mode */ } };

function makeApi(key) {
  return async (path, opts = {}) => {
    const res = await fetch(path, { ...opts, headers: { "X-Api-Key": key, ...(opts.headers || {}) } });
    if (!res.ok) {
      if (res.status === 401) throw new Error("That API key was not accepted.");
      if (res.status === 413) throw new Error("That file is too large.");
      const detail = await res.json().then((j) => j.detail).catch(() => null);
      throw new Error(typeof detail === "string" ? detail : `Request failed (${res.status}).`);
    }
    return res.json();
  };
}

function SignIn({ onKey }) {
  const [value, setValue] = useState("");
  const [error, setError] = useState("");
  const submit = async () => {
    try {
      await makeApi(value.trim())("/web/me");
      onKey(value.trim());
    } catch (e) { setError(e.message); }
  };
  return (
    <main className="signin">
      <h1>nzb<b>forgeget</b></h1>
      <p>Enter your API key to add and see your downloads.</p>
      <input type="password" value={value} placeholder="API key" autoFocus aria-label="API key"
        onChange={(e) => setValue(e.target.value)} onKeyDown={(e) => e.key === "Enter" && submit()} />
      <button onClick={submit}>Sign in</button>
      {error && <p className="error" role="alert">{error}</p>}
    </main>
  );
}

function Progress({ job }) {
  const p = percent(job);
  const failed = job.status === "failed";
  return (
    <div className="state">
      <div className={`bar ${failed ? "bad" : job.status === "done" ? "good" : ""}`} role="progressbar"
        aria-valuenow={p} aria-valuemin={0} aria-valuemax={100} aria-label={`${job.name}: ${job.state}`}>
        <span style={{ width: `${failed ? 100 : p}%` }} />
      </div>
      <small>
        {job.state}{job.status === "downloading" && job.rate ? ` · ${p}% · ${fmtSize(job.rate)}/s · ${fmtLeft(job.remaining, job.rate)}` : busy(job) && p > 0 && p < 100 ? ` · ${p}%` : ""}
        {failed && job.message ? `: ${job.message}` : ""}
      </small>
    </div>
  );
}

function CopyLink({ job }) {
  const [copied, setCopied] = useState(false);
  const copy = async (e) => {
    e.stopPropagation();
    try {
      await navigator.clipboard.writeText(fullLink(job));
      setCopied(true);
      setTimeout(() => setCopied(false), 1500);
    } catch { window.prompt("Copy this link", fullLink(job)); }
  };
  return <button className="link" onClick={copy}>{copied ? "Copied" : "Copy link"}</button>;
}

function Files({ job, base }) {
  if (job.status !== "done") return null;
  if (!job.files?.length) return <p className="empty">There are no files.</p>;
  return (
    <>
      <table className="files">
        <thead><tr><th>File</th><th className="num">Size</th><th /></tr></thead>
        <tbody>
          {job.files.map((f) => (
            <tr key={f.index}>
              <td className="name">{f.path}</td>
              <td className="num">{fmtSize(f.size)}</td>
              <td className="num"><a className="btn" href={`${base}/file/${f.index}`} download>Download</a></td>
            </tr>
          ))}
        </tbody>
      </table>
      {job.files.length > 1 && <p><a className="btn alt" href={`${base}/all.tar`} download>Download everything (.tar)</a></p>}
    </>
  );
}

// What a download link opens: no sign-in, the token in the address is the key.
function Shared({ token }) {
  const [job, setJob] = useState(null);
  const [error, setError] = useState("");
  useEffect(() => {
    let timer, stopped = false;
    const load = () => fetch(`/web/share/${token}`).then(async (r) => {
      if (stopped) return;
      if (!r.ok) { setError((await r.json().catch(() => ({}))).detail || "This link does not work."); return; }
      const j = await r.json();
      setJob(j);
      if (busy(j)) timer = setTimeout(load, 2000);
    }).catch(() => { if (!stopped) timer = setTimeout(load, 5000); });
    load();
    return () => { stopped = true; clearTimeout(timer); };
  }, [token]);
  return (
    <div className="app">
      <header className="topbar"><a className="logo" href="/">nzb<b>forgeget</b></a></header>
      <main className="wrap">
        {error ? <p className="error" role="alert">{error}</p> : !job ? null : (
          <section className="card">
            <h2>{job.name}</h2>
            <p className="count">{fmtSize(job.total)} · added {fmtDate(job.added)}</p>
            <Progress job={job} />
            {busy(job) && <p className="count">This page follows the download. The files appear here when it is done.</p>}
            <Files job={job} base={`/d/${token}`} />
          </section>
        )}
      </main>
    </div>
  );
}

function Upload({ api, me, onAdded }) {
  const [category, setCategory] = useState("");
  const [over, setOver] = useState(false);
  const [working, setWorking] = useState(false);
  const [note, setNote] = useState(null); // { error } or { added: [jobs] }
  const input = useRef(null);
  const send = async (files) => {
    const list = [...files].filter((f) => f.name.toLowerCase().endsWith(".nzb"));
    if (!list.length) { setNote({ error: "Choose one or more .nzb files." }); return; }
    setWorking(true);
    const added = [];
    try {
      for (const file of list) {
        const query = new URLSearchParams({ name: file.name, category });
        added.push(await api(`/web/jobs?${query}`, { method: "POST", body: file, headers: { "Content-Type": "application/x-nzb" } }));
      }
      setNote({ added });
    } catch (e) { setNote({ error: e.message, added }); }
    setWorking(false);
    if (input.current) input.current.value = "";
    onAdded();
  };
  return (
    <section className="card">
      <h3>Add a download</h3>
      <div className={`drop ${over ? "over" : ""}`}
        onDragOver={(e) => { e.preventDefault(); setOver(true); }} onDragLeave={() => setOver(false)}
        onDrop={(e) => { e.preventDefault(); setOver(false); send(e.dataTransfer.files); }}>
        <p>Drop NZB files here, or</p>
        <label className="btn">Choose NZB files
          <input ref={input} className="sr" type="file" accept=".nzb" multiple disabled={working} onChange={(e) => send(e.target.files)} />
        </label>
        <label className="cat">Category{" "}
          <select value={category} onChange={(e) => setCategory(e.target.value)}>
            <option value="">None</option>
            {me.categories.map((c) => <option key={c}>{c}</option>)}
          </select>
        </label>
      </div>
      {!me.server && <p className="error">No news server is set up yet (NNTP_HOST): downloads wait in the queue.</p>}
      {working && <p className="count">Uploading…</p>}
      {note?.error && <p className="error" role="alert">{note.error}</p>}
      {note?.added?.map((j) => (
        <p key={j.id} className="added">
          <b>{j.name}</b> is in the queue. Your download link: <a href={j.link}>{fullLink(j)}</a> <CopyLink job={j} />
        </p>
      ))}
      <p className="count">
        The link shows the progress and, when the download is done, the files. It works without signing in, so share it only with people who may have the files.
        {me.link_days > 0 && ` Downloads added here are removed after ${me.link_days} days.`}
      </p>
    </section>
  );
}

function Downloads({ api, me }) {
  const [everybody, setEverybody] = useState(false);
  const [data, setData] = useState(null);
  const [open, setOpen] = useState(null); // details of one download
  const [error, setError] = useState("");
  const load = useCallback(() => api(`/web/jobs${everybody ? "?all=1" : ""}`).then((d) => { setData(d); setError(""); }).catch((e) => setError(e.message)), [api, everybody]);
  useEffect(() => {
    load();
    const timer = setInterval(load, 2000);
    return () => clearInterval(timer);
  }, [load]);
  const act = async (e, path, method = "POST") => {
    e.stopPropagation();
    try { await api(path, { method }); } catch (err) { setError(err.message); }
    load();
  };
  const show = async (job) => {
    if (open?.id === job.id) { setOpen(null); return; }
    try { setOpen(await api(`/web/jobs/${job.id}`)); } catch (e) { setError(e.message); }
  };
  const status = data?.status;
  return (
    <main className="wrap">
      <Upload api={api} me={me} onAdded={load} />
      <div className="toolbar">
        <h2>{everybody ? "All downloads" : "My downloads"}</h2>
        {status && <span className="count">{status.paused ? "Paused" : status.rate ? `${fmtSize(status.rate)}/s over ${status.connections} connections` : "Idle"} · {fmtSize(status.free)} free</span>}
        <span className="right">
          {me.is_admin && <label><input type="checkbox" checked={everybody} onChange={(e) => setEverybody(e.target.checked)} /> Everybody's</label>}
          {me.is_admin && status && <button className="link" onClick={(e) => act(e, `/web/downloading/${status.paused ? "resume" : "pause"}`)}>{status.paused ? "Resume all" : "Pause all"}</button>}
        </span>
      </div>
      {error && <p className="error" role="alert">{error}</p>}
      {data && !data.jobs.length ? <p className="empty">Nothing here yet. Add an NZB file above; Sonarr and Radarr add theirs through the NZBGet API.</p> : (
        <table className="jobs">
          <thead><tr><th>Name</th><th className="c-state">Status</th><th className="num c-size">Size</th><th className="c-date">Added</th><th className="c-act" /></tr></thead>
          <tbody>
            {data?.jobs.map((j) => (
              <FragmentRow key={j.id} job={j} open={open?.id === j.id ? open : null} onShow={() => show(j)} act={act} />
            ))}
          </tbody>
        </table>
      )}
    </main>
  );
}

function FragmentRow({ job, open, onShow, act }) {
  return (
    <>
      <tr className={open ? "sel" : ""} onClick={onShow}>
        <td className="name"><button className="link" aria-expanded={!!open}>{job.name}</button>{job.category && <span className="tag">{job.category}</span>}{job.source === "api" && <span className="tag">API</span>}</td>
        <td><Progress job={job} /></td>
        <td className="num">{fmtSize(job.total)}</td>
        <td className="c-date">{fmtDate(job.added)}</td>
        <td className="c-act">
          <CopyLink job={job} />
          {(job.status === "queued" || job.status === "downloading") && <button className="link" onClick={(e) => act(e, `/web/jobs/${job.id}/pause`)}>Pause</button>}
          {job.status === "paused" && <button className="link" onClick={(e) => act(e, `/web/jobs/${job.id}/resume`)}>Resume</button>}
          {job.status === "failed" && <button className="link" onClick={(e) => act(e, `/web/jobs/${job.id}/retry`)}>Retry</button>}
          <button className="link danger" onClick={(e) => window.confirm(`Remove ${job.name} and its files?`) ? act(e, `/web/jobs/${job.id}`, "DELETE") : e.stopPropagation()}>Remove</button>
        </td>
      </tr>
      {open && (
        <tr className="detail"><td colSpan={5}>
          <p>Download link: <a href={job.link}>{fullLink(job)}</a></p>
          {job.status === "done" ? <Files job={open} base={job.link} /> : <p className="count">{job.message || "The files appear here when the download is done."}</p>}
        </td></tr>
      )}
    </>
  );
}

export default function App() {
  const shared = window.location.pathname.match(/^\/d\/([0-9a-f]{48})$/);
  const [key, setKey] = useState(remembered);
  const [me, setMe] = useState(null);
  const api = useMemo(() => makeApi(key), [key]);
  const signedOut = () => { remember(""); setKey(""); setMe(null); };

  useEffect(() => {
    if (!key || shared) return;
    api("/web/me").then(setMe).catch(signedOut);
  }, [api, key]);

  if (shared) return <Shared token={shared[1]} />;
  if (!key) return <SignIn onKey={(k) => { remember(k); setKey(k); }} />;
  if (!me) return null;
  return (
    <div className="app">
      <header className="topbar">
        <span className="logo">nzb<b>forgeget</b></span>
        <nav><button onClick={signedOut}>Sign out ({me.username})</button></nav>
      </header>
      <Downloads api={api} me={me} />
    </div>
  );
}
