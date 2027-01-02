import { useCallback, useEffect, useMemo, useRef, useState } from "preact/compat";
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
    // With a key: that user. Without: the single sign-on session of this browser.
    const auth = key ? { "X-Api-Key": key } : { "X-Requested-With": "nzbforgeget" };
    const res = await fetch(path, { ...opts, headers: { ...auth, ...(opts.headers || {}) } });
    if (!res.ok) {
      if (res.status === 401) throw new Error(key ? "That API key was not accepted." : "You are not signed in.");
      if (res.status === 413) throw new Error("That file is too large.");
      const detail = await res.json().then((j) => j.detail).catch(() => null);
      throw new Error(typeof detail === "string" ? detail : `Request failed (${res.status}).`);
    }
    return res.json();
  };
}

function SignIn({ onKey, sso, local }) {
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
      {sso && <p><a className="btn" href="/auth/login">Sign in with single sign-on</a></p>}
      {local && (
        <>
          <p>{sso ? "Or sign in with your API key:" : "Enter your API key to add and see your downloads."}</p>
          <input type="password" value={value} placeholder="API key" autoFocus={!sso} aria-label="API key"
            onChange={(e) => setValue(e.target.value)} onKeyDown={(e) => e.key === "Enter" && submit()} />
          <button onClick={submit}>Sign in</button>
        </>
      )}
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
        {job.state}{job.seeding ? ` · ${fmtSize(job.uploaded)} sent${job.up_rate ? ` · ↑ ${fmtSize(job.up_rate)}/s` : ""}` : job.status === "downloading" && job.kind === "torrent" && !job.rate ? (job.total ? ` · ${p}% · ${job.peers} peers` : "") : job.status === "downloading" && job.rate ? ` · ${p}% · ${fmtSize(job.rate)}/s · ${fmtLeft(job.remaining, job.rate)}` : busy(job) && p > 0 && p < 100 ? ` · ${p}%` : ""}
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
  const [magnet, setMagnet] = useState("");
  const input = useRef(null);
  const types = me.torrents ? [".nzb", ".torrent"] : [".nzb"];
  const what = me.torrents ? "NZB or torrent files" : "NZB files";
  const add = (name, body, type) => {
    const query = new URLSearchParams({ name, category });
    return api(`/web/jobs?${query}`, { method: "POST", body, headers: { "Content-Type": type } });
  };
  const sendMagnet = async (e) => {
    e.preventDefault();
    const link = magnet.trim();
    if (!/^magnet:/i.test(link)) { setNote({ error: "A magnet link starts with magnet:?" }); return; }
    setWorking(true);
    try {
      setNote({ added: [await add("", link, "text/plain")] });
      setMagnet("");
    } catch (err) { setNote({ error: err.message }); }
    setWorking(false);
    onAdded();
  };
  const send = async (files) => {
    const list = [...files].filter((f) => types.some((end) => f.name.toLowerCase().endsWith(end)));
    if (!list.length) { setNote({ error: `Choose one or more ${types.join(" or ")} files.` }); return; }
    setWorking(true);
    const added = [];
    try {
      for (const file of list) {
        added.push(await add(file.name, file, file.name.toLowerCase().endsWith(".torrent") ? "application/x-bittorrent" : "application/x-nzb"));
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
        <p>Drop {what} here, or</p>
        <label className="btn">Choose {what}
          <input ref={input} className="sr" type="file" accept={types.join(",")} multiple disabled={working} onChange={(e) => send(e.target.files)} />
        </label>
        <label className="cat">Category{" "}
          <select value={category} onChange={(e) => setCategory(e.target.value)}>
            <option value="">None</option>
            {me.categories.map((c) => <option key={c}>{c}</option>)}
          </select>
        </label>
      </div>
      {me.torrents && (
        <form className="magnet" onSubmit={sendMagnet}>
          <input type="text" value={magnet} placeholder="Or paste a magnet link" aria-label="Magnet link" onChange={(e) => setMagnet(e.target.value)} />
          <button className="btn" disabled={working || !magnet.trim()}>Add</button>
        </form>
      )}
      {!me.server && <p className="error">No news server is set up yet (NNTP_HOST): NZB downloads wait in the queue.</p>}
      {working && <p className="count">Uploading…</p>}
      {note?.error && <p className="error" role="alert">{note.error}</p>}
      {note?.added?.map((j) => (
        <p key={j.id} className="added">
          <b>{j.name}</b> is in the queue. Your download link: <a href={j.link}>{fullLink(j)}</a> <CopyLink job={j} />
        </p>
      ))}
      <p className="count">
        The link shows the progress and, when the download is done, the files. It works without signing in, so share it only with people who may have the files.
        {me.guest_hours
          ? ` Your downloads are removed ${me.guest_hours} hours after you added them.`
          : me.link_days > 0 && ` Downloads added here are removed after ${me.link_days} days.`}
      </p>
    </section>
  );
}

// A list of downloads that refreshes itself; a row opens to show the link and the files.
function useJobs(api, path) {
  const [data, setData] = useState(null);
  const [open, setOpen] = useState(null); // details of one download
  const [error, setError] = useState("");
  const load = useCallback(() => api(path).then((d) => { setData(d); setError(""); }).catch((e) => setError(e.message)), [api, path]);
  useEffect(() => {
    load();
    const timer = setInterval(load, 2000);
    return () => clearInterval(timer);
  }, [load]);
  const act = async (e, target, method = "POST") => {
    e.stopPropagation();
    try { await api(target, { method }); } catch (err) { setError(err.message); }
    load();
  };
  const show = async (job) => {
    if (open?.id === job.id) { setOpen(null); return; }
    try { setOpen(await api(`/web/jobs/${job.id}`)); } catch (e) { setError(e.message); }
  };
  return { data, open, error, load, act, show };
}

function JobTable({ jobs, open, show, act, owners, empty }) {
  if (jobs && !jobs.length) return <p className="empty">{empty}</p>;
  return (
    <table className="jobs">
      <thead><tr><th>Name</th>{owners && <th className="c-owner">User</th>}<th className="c-state">Status</th><th className="num c-size">Size</th><th className="c-date">Added</th><th className="c-act" /></tr></thead>
      <tbody>
        {jobs?.map((j) => (
          <FragmentRow key={j.id} job={j} open={open?.id === j.id ? open : null} onShow={() => show(j)} act={act} owners={owners} />
        ))}
      </tbody>
    </table>
  );
}

function Downloads({ api, me }) {
  const { data, open, error, load, act, show } = useJobs(api, "/web/jobs");
  const status = data?.status;
  return (
    <main className="wrap">
      <Upload api={api} me={me} onAdded={load} />
      <div className="toolbar">
        <h2>My downloads</h2>
        {status && <span className="count">{status.paused ? "Paused" : status.rate ? `${fmtSize(status.rate)}/s${status.connections ? ` over ${status.connections} connections` : ""}` : "Idle"}{status.up_rate ? ` · ↑ ${fmtSize(status.up_rate)}/s` : ""} · {fmtSize(status.free)} free</span>}
      </div>
      {error && <p className="error" role="alert">{error}</p>}
      <JobTable jobs={data?.jobs} open={open} show={show} act={act}
        empty={`Nothing here yet. Add ${me.torrents ? "an NZB file, torrent file or magnet link" : "an NZB file"} above; Sonarr and Radarr add theirs through the API.`} />
    </main>
  );
}

const fmtUptime = (s) => (s < 3600 ? `${Math.floor(s / 60)} min` : s < 86400 ? `${Math.floor(s / 3600)} h ${Math.floor((s % 3600) / 60)} min` : `${Math.floor(s / 86400)} d ${Math.floor((s % 86400) / 3600)} h`);

// The HTTP proxy of the torrent client. Its password is never sent back, so a change means typing it again.
function TorrentProxy({ api, proxy, onSaved }) {
  const [value, setValue] = useState("");
  const [error, setError] = useState("");
  const [working, setWorking] = useState(false);
  const save = async (address) => {
    setWorking(true);
    try {
      await api("/web/torrents/proxy", { method: "POST", body: address, headers: { "Content-Type": "text/plain" } });
      setValue(""); setError("");
    } catch (e) { setError(e.message); }
    setWorking(false);
    onSaved();
  };
  const remove = () => window.confirm("Stop using the proxy? Others in a torrent then see the address of this server.") && save("");
  return (
    <section className="card wide">
      <div className="cardhead">
        <h3>HTTP proxy for torrents</h3>
        {proxy && !proxy.env && <button className="link danger" disabled={working} onClick={remove}>Remove</button>}
      </div>
      {proxy ? <p className="what">{proxy.address && <>Torrents go through <b>{proxy.address}</b></>}{proxy.env && <span className="tag">TORRENT_PROXY</span>}</p>
        : <p className="count">None: torrents connect directly, and others see the address of this server.</p>}
      {proxy?.problem && <p className="error" role="alert">Not working: {proxy.problem}. Nothing is fetched around the proxy.</p>}
      {proxy?.env ? <p className="count">Set in the environment; change it there.</p> : (
        <form className="magnet" onSubmit={(e) => { e.preventDefault(); save(value.trim()); }}>
          <input type="text" value={value} placeholder="http://gluetun:8888 or http://user:password@gluetun:8888" aria-label="Address of the HTTP proxy"
            autoComplete="off" spellCheck={false} onChange={(e) => setValue(e.target.value)} />
          <button className="btn" disabled={working || !value.trim()}>{proxy ? "Change" : "Use proxy"}</button>
        </form>
      )}
      {error && <p className="error" role="alert">{error}</p>}
      {proxy && <p className="count">Only torrents with an http or https tracker work through an HTTP proxy, and nobody can connect to this server.</p>}
    </section>
  );
}

// The admin page: what the downloader is doing right now, and everybody's downloads.
function Admin({ api }) {
  const { data, open, error, load, act, show } = useJobs(api, "/web/admin");
  const [filter, setFilter] = useState("active");
  const [who, setWho] = useState("");
  if (!data) return <main className="wrap">{error && <p className="error" role="alert">{error}</p>}</main>;
  const s = data.status;
  const fetching = data.jobs.find((j) => j.id === s.fetching);
  const processing = data.jobs.find((j) => j.id === s.processing);
  const shown = data.jobs.filter((j) => (!who || j.owner === who)
    && (filter === "all" || (filter === "active" ? busy(j) : j.status === filter)));
  const tab = (value, label, n) => (
    <button key={value} className={`chip ${filter === value ? "on" : ""}`} aria-pressed={filter === value} onClick={() => setFilter(value)}>{label}{n != null && ` ${n}`}</button>
  );
  const t = s.torrents; // null when torrents are off
  const active = s.waiting + s.paused_jobs + s.unpacking + (s.fetching ? 1 : 0) + (t ? t.fetching : 0);
  return (
    <main className="wrap">
      <div className="cards">
        <section className="card now">
          <div className="cardhead">
            <h3>Downloader</h3>
            <button className="btn" onClick={(e) => act(e, `/web/downloading/${s.paused ? "resume" : "pause"}`)}>{s.paused ? "Resume all" : "Pause all"}</button>
          </div>
          {!s.server && !t ? <p className="error">No news server is set up (NNTP_HOST).</p>
            : s.paused ? <p><b>Paused.</b> Nothing is fetched until you resume.</p>
            : fetching ? (
              <>
                <p className="what"><b>{fetching.name}</b>{fetching.owner && <span className="tag">{fetching.owner}</span>}</p>
                <Progress job={fetching} />
              </>
            ) : !t?.fetching && <p className="count">Idle: nothing to fetch.</p>}
          {!s.paused && t?.fetching > 0 && <p className="what">Fetching {t.fetching} {t.fetching === 1 ? "torrent" : "torrents"}</p>}
          {processing && (
            <p className="what">{processing.state}: <b>{processing.name}</b>{processing.owner && <span className="tag">{processing.owner}</span>}</p>
          )}
        </section>
        <section className="card">
          <h3>Right now</h3>
          <dl className="facts">
            <dt>Speed</dt><dd>{fmtSize(s.rate)}/s</dd>
            <dt>Connections</dt><dd>{s.connections} of {s.max_connections}</dd>
            <dt>News server</dt><dd>{s.server || "–"}</dd>
            {t && <><dt>Torrents</dt><dd>{t.fetching} fetching, {t.seeding} seeding</dd><dt>Peers</dt><dd>{t.peers}</dd></>}
            {t && <><dt>Sending</dt><dd>{fmtSize(s.up_rate)}/s</dd></>}
            <dt>Free space</dt><dd>{fmtSize(s.free)}</dd>
            <dt>Running for</dt><dd>{fmtUptime(s.uptime)}</dd>
          </dl>
        </section>
        <section className="card">
          <h3>Users</h3>
          <table className="plain">
            <thead><tr><th>User</th><th className="num">Active</th><th className="num">Downloads</th><th className="num">Size</th></tr></thead>
            <tbody>
              {data.users.map((u) => (
                <tr key={u.username} className={who === u.username ? "sel" : ""}>
                  <td><button className="link" aria-pressed={who === u.username} onClick={() => setWho(who === u.username ? "" : u.username)}>{u.username}</button>{u.is_admin && <span className="tag">admin</span>}</td>
                  <td className="num">{u.active}</td><td className="num">{u.downloads}</td><td className="num">{fmtSize(u.bytes)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </section>
        {t && <TorrentProxy api={api} proxy={t.proxy} onSaved={load} />}
      </div>
      <div className="toolbar">
        <h2>{who ? `Downloads of ${who}` : "All downloads"}</h2>
        {who && <button className="link" onClick={() => setWho("")}>Show everybody</button>}
        <span className="right chips">
          {tab("active", "Active", active)}{tab("done", "Done", s.done)}{tab("failed", "Failed", s.failed)}{tab("all", "All", data.jobs.length)}
        </span>
      </div>
      {error && <p className="error" role="alert">{error}</p>}
      <JobTable jobs={shown} open={open} show={show} act={act} owners
        empty={filter === "active" ? "Nothing is waiting or being fetched." : "No downloads here."} />
    </main>
  );
}

function FragmentRow({ job, open, onShow, act, owners }) {
  return (
    <>
      <tr className={open ? "sel" : ""} onClick={onShow}>
        <td className="name"><button className="link" aria-expanded={!!open}>{job.name}</button>{job.category && <span className="tag">{job.category}</span>}{job.kind === "torrent" && <span className="tag">Torrent</span>}{job.source === "api" && <span className="tag">API</span>}</td>
        {owners && <td className="c-owner">{job.owner || "–"}</td>}
        <td><Progress job={job} /></td>
        <td className="num c-size">{job.total ? fmtSize(job.total) : "–"}</td>
        <td className="c-date">{fmtDate(job.added)}</td>
        <td className="c-act">
          <CopyLink job={job} />
          {(job.status === "queued" || job.status === "downloading") && <button className="link" onClick={(e) => act(e, `/web/jobs/${job.id}/pause`)}>Pause</button>}
          {job.status === "paused" && <button className="link" onClick={(e) => act(e, `/web/jobs/${job.id}/resume`)}>Resume</button>}
          {job.seeding && <button className="link" title="Stop sharing this torrent with others; the files stay" onClick={(e) => act(e, `/web/jobs/${job.id}/unseed`)}>Stop seeding</button>}
          {job.status === "failed" && <button className="link" onClick={(e) => act(e, `/web/jobs/${job.id}/retry`)}>Retry</button>}
          <button className="link danger" onClick={(e) => window.confirm(`Remove ${job.name} and its files?`) ? act(e, `/web/jobs/${job.id}`, "DELETE") : e.stopPropagation()}>Remove</button>
        </td>
      </tr>
      {open && (
        <tr className="detail"><td colSpan={owners ? 6 : 5}>
          <p>Download link: <a href={job.link}>{fullLink(job)}</a></p>
          {job.status === "done" ? <Files job={open} base={job.link} /> : <p className="count">{job.message || "The files appear here when the download is done."}</p>}
        </td></tr>
      )}
    </>
  );
}

export default function App() {
  const shared = window.location.pathname.match(/^\/d\/([0-9a-f]{48})$/);
  const [sso, setSso] = useState(null); // null until the server has said whether single sign-on is on
  const [local, setLocal] = useState(true); // whether an API key is a way in
  const [key, setKey] = useState(remembered);
  const [me, setMe] = useState(null);
  const [checked, setChecked] = useState(false);
  const [page, setPage] = useState("downloads");
  // A key signs in where it may; otherwise the single sign-on session of this browser does.
  const api = useMemo(() => makeApi(local ? key : ""), [key, local]);

  useEffect(() => {
    if (shared) return;
    fetch("/web/sso").then((r) => r.json())
      .then((d) => { setLocal(d.local !== false); setSso(!!d.enabled); })
      .catch(() => setSso(false));
  }, []);

  const signedOut = () => {
    const withKey = local && key;
    remember(""); setKey(""); setMe(null);
    if (sso && !withKey) window.location.href = "/auth/logout";
  };

  useEffect(() => {
    if (shared || sso === null) return;
    if (!sso && !key) { setChecked(true); return; }
    // A key that is no longer good is dropped; with single sign-on the session gets its turn next.
    api("/web/me").then((found) => { setMe(found); setChecked(true); })
      .catch(() => { if (local && key) { remember(""); setKey(""); if (!sso) setChecked(true); } else setChecked(true); });
  }, [api, key, sso, local]);

  if (shared) return <Shared token={shared[1]} />;
  if (sso === null || !checked) return null;
  if (!me) return <SignIn sso={sso} local={local} onKey={(k) => { remember(k); setChecked(false); setKey(k); }} />;
  return (
    <div className="app">
      <header className="topbar">
        <span className="logo">nzb<b>forgeget</b></span>
        <nav>
          {me.is_admin && <button className={page === "downloads" ? "on" : ""} aria-current={page === "downloads" ? "page" : undefined} onClick={() => setPage("downloads")}>Downloads</button>}
          {me.is_admin && <button className={page === "admin" ? "on" : ""} aria-current={page === "admin" ? "page" : undefined} onClick={() => setPage("admin")}>Admin</button>}
          <button onClick={signedOut}>Sign out ({me.username})</button>
        </nav>
      </header>
      {me.is_admin && page === "admin" ? <Admin api={api} /> : <Downloads api={api} me={me} />}
    </div>
  );
}
