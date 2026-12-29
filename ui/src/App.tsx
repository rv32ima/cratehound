import { useCallback, useEffect, useRef, useState } from "preact/hooks";
import { api } from "./api";
import { AlbumModal } from "./components/AlbumModal";
import { Logo } from "./components/Logo";
import type {
  AlbumRecord,
  BandcampCollectionEntry,
  DenylistEntry,
  DownloadRecord,
  EventRecord,
  SystemStatusResponse,
} from "./types";

type Tab = "albums" | "downloads" | "bandcamp" | "denylist" | "events";

export function App() {
  const [tab, setTab] = useState<Tab>("albums");
  const [status, setStatus] = useState<SystemStatusResponse | null>(null);
  const [albums, setAlbums] = useState<AlbumRecord[]>([]);
  const [downloads, setDownloads] = useState<DownloadRecord[]>([]);
  const [denylist, setDenylist] = useState<DenylistEntry[]>([]);
  const [events, setEvents] = useState<EventRecord[]>([]);
  const [bandcampItems, setBandcampItems] = useState<BandcampCollectionEntry[]>([]);
  const [bandcampTotal, setBandcampTotal] = useState(0);
  const [bandcampQuery, setBandcampQuery] = useState("");
  const [bandcampPage, setBandcampPage] = useState(0);
  const bandcampPageSize = 50;

  const [statusFilter, setStatusFilter] = useState("all");
  const [searchQuery, setSearchQuery] = useState("");
  const [selectedAlbumId, setSelectedAlbumId] = useState<number | null>(null);
  const [toast, setToast] = useState<string | null>(null);
  const [wsConnected, setWsConnected] = useState(false);
  const [wsTick, setWsTick] = useState(0);

  const [denyKind, setDenyKind] = useState("user");
  const [denyUser, setDenyUser] = useState("");
  const [denyDir, setDenyDir] = useState("");
  const [denyReason, setDenyReason] = useState("");

  const showToast = useCallback((msg: string) => {
    setToast(msg);
    setTimeout(() => setToast((cur) => (cur === msg ? null : cur)), 3500);
  }, []);

  const refresh = useCallback(async () => {
    try {
      const [st, alb, dls, deny, ev, bc] = await Promise.all([
        api.status(),
        api.albums(statusFilter, searchQuery),
        api.downloads(false),
        api.denylist(),
        api.events(),
        api.bandcampCollection(bandcampQuery, bandcampPageSize, bandcampPage * bandcampPageSize),
      ]);
      setStatus(st);
      setAlbums(alb.albums);
      setDownloads(dls.downloads);
      setDenylist(deny.denylist);
      setEvents(ev.events);
      setBandcampItems(bc.items);
      setBandcampTotal(bc.total);
    } catch (e) {
      console.error("refresh error", e);
    }
  }, [statusFilter, searchQuery, bandcampQuery, bandcampPage]);

  const refreshRef = useRef(refresh);
  refreshRef.current = refresh;

  useEffect(() => {
    refresh();
  }, [refresh]);

  useEffect(() => {
    let ws: WebSocket | null = null;
    let reconnectTimer: number | null = null;
    let closed = false;
    let backoffMs = 1000;

    const connect = () => {
      if (closed) return;
      const proto = window.location.protocol === "https:" ? "wss:" : "ws:";
      ws = new WebSocket(`${proto}//${window.location.host}/api/ws`);

      ws.onopen = () => {
        setWsConnected(true);
        backoffMs = 1000;
      };

      ws.onmessage = () => {
        refreshRef.current();
        setWsTick((t) => t + 1);
      };

      ws.onclose = () => {
        setWsConnected(false);
        if (!closed) {
          reconnectTimer = window.setTimeout(connect, backoffMs);
          backoffMs = Math.min(backoffMs * 2, 10000);
        }
      };

      ws.onerror = () => {
        ws?.close();
      };
    };

    connect();
    return () => {
      closed = true;
      if (reconnectTimer !== null) window.clearTimeout(reconnectTimer);
      ws?.close();
    };
  }, []);

  const togglePause = async () => {
    if (!status) return;
    const next = !status.rate_limit.paused;
    await api.setPaused(next);
    showToast(next ? "paused searching" : "resumed searching");
    refresh();
  };

  const triggerSync = async () => {
    await api.triggerSync();
    showToast("lidarr sync triggered");
    setTimeout(refresh, 1500);
  };

  const resetCircuit = async () => {
    await api.resetCircuit();
    showToast("slskd circuit breaker reset");
    refresh();
  };

  const submitDenylist = async (e: Event) => {
    e.preventDefault();
    if (!denyUser.trim()) return;
    await api.addDenylist(denyKind, denyUser, denyDir, denyReason);
    setDenyUser("");
    setDenyDir("");
    setDenyReason("");
    showToast("added to denylist");
    refresh();
  };

  const rl = status?.rate_limit;

  return (
    <div class="shell">
      <header class="topbar">
        <div class="brand">
          <Logo size={36} />
          <div>
            <div class="brand-name">cratehound</div>
            <div class="brand-sub">
              {status ? status.sources.join(" -> ") : "..."}
            </div>
          </div>
        </div>
        <div class="status-strip">
          <span class="status-item">
            <span class={`dot ${wsConnected ? "ok" : "warn"}`} />
            {wsConnected ? "live" : "reconnecting"}
          </span>
          <button onClick={triggerSync}>sync lidarr</button>
          {status?.bandcamp?.enabled && (
            <button
              onClick={async () => {
                await api.triggerBandcampSync();
                showToast("bandcamp collection sync triggered");
              }}
            >
              sync bandcamp
            </button>
          )}
          <button class={rl?.paused ? "primary" : ""} onClick={togglePause}>
            {rl?.paused ? "resume searching" : "pause searching"}
          </button>
          {status?.discord_configured && (
            <button
              onClick={async () => {
                try {
                  await api.testNotification();
                  showToast("sent test discord alert");
                } catch (e) {
                  showToast(`webhook test failed: ${e}`);
                }
              }}
            >
              test webhook
            </button>
          )}
          {(rl?.circuit_open || rl?.tidal?.circuit_open) && (
            <button class="danger" onClick={resetCircuit}>
              reset circuit breaker
            </button>
          )}
        </div>
      </header>

      <div class="cards">
        <div class="card">
          <div class="card-label">Lidarr</div>
          <div class="card-val">
            <span class={`dot ${status?.lidarr.connected ? "ok" : "err"}`} />
            {status?.lidarr.connected ? "connected" : "offline"}
          </div>
          <div class="card-sub">{status?.lidarr.detail ?? "—"}</div>
        </div>

        <div class="card">
          <div class="card-label">slskd / Soulseek</div>
          <div class="card-val">
            <span class={`dot ${status?.slskd.connected ? "ok" : "err"}`} />
            {status?.slskd.connected ? "logged in" : "disconnected"}
          </div>
          <div class="card-sub">{status?.slskd.detail ?? "—"}</div>
        </div>

        {status?.bandcamp?.enabled && (
          <div class="card">
            <div class="card-label">Bandcamp Collection</div>
            <div class="card-val">
              <span
                class={`dot ${
                  !status.bandcamp.cookie_present || status.bandcamp.error
                    ? "err"
                    : "ok"
                }`}
              />
              {status.bandcamp.cookie_present
                ? `${status.bandcamp.collection_count} albums indexed`
                : "missing cookie"}
            </div>
            <div class="card-sub">
              {status.bandcamp.error ??
                (status.bandcamp.last_sync
                  ? `synced ${new Date(status.bandcamp.last_sync).toLocaleTimeString()}`
                  : "syncing...")}
            </div>
          </div>
        )}

        <div class="card">
          <div class="card-label">Tidal (tiddl)</div>
          <div class="card-val">
            <span
              class={`dot ${
                !status?.tidal.enabled
                  ? "muted"
                  : !status.tidal.auth_present || rl?.tidal?.circuit_open
                    ? "err"
                    : rl?.tidal?.ready
                      ? "ok"
                      : "warn"
              }`}
            />
            {!status?.tidal.enabled
              ? "disabled"
              : !status.tidal.auth_present
                ? "missing auth.json"
                : rl?.tidal
                  ? `${rl.tidal.downloads_last_hour}/${rl.tidal.max_downloads_per_hour} hr · ${rl.tidal.downloads_last_day}/${rl.tidal.max_downloads_per_day} day`
                  : `ready (${status.tidal.quality})`}
          </div>
          <div class="card-sub">
            {status?.tidal.error ??
              rl?.tidal?.block_reason ??
              `ready (${status?.tidal.quality ?? "high"})`}
          </div>
        </div>

        <div class="card">
          <div class="card-label">Soulseek Rate Budget</div>
          <div class="card-val">
            <span
              class={`dot ${
                rl?.circuit_open ? "err" : rl?.paused ? "warn" : rl?.ready_for_slskd ? "ok" : "warn"
              }`}
            />
            {rl ? `${rl.searches_last_hour}/${rl.max_searches_per_hour} hr · ${rl.searches_last_day}/${rl.max_searches_per_day} day` : "—"}
          </div>
          <div class="card-sub">
            {rl?.block_reason ?? "ready for next search"}
          </div>
        </div>

        <div class="card">
          <div class="card-label">Index &amp; Downloads</div>
          <div class="card-val">
            {status?.counts
              ? `${status.counts.wanted} wanted · ${status.counts.backoff} backoff`
              : "—"}
          </div>
          <div class="card-sub">
            active dls: {status?.active_downloads ?? 0}/{status?.max_concurrent_downloads ?? 0} · imported:{" "}
            {status?.counts?.imported ?? 0}
          </div>
        </div>
      </div>

      <div class="tabs">
        <button
          class={`tab ${tab === "albums" ? "active" : ""}`}
          onClick={() => setTab("albums")}
        >
          wanted index ({status?.counts?.total ?? 0})
        </button>
        <button
          class={`tab ${tab === "downloads" ? "active" : ""}`}
          onClick={() => setTab("downloads")}
        >
          downloads ({downloads.length})
        </button>
        {status?.bandcamp?.enabled && (
          <button
            class={`tab ${tab === "bandcamp" ? "active" : ""}`}
            onClick={() => setTab("bandcamp")}
          >
            bandcamp ({status.bandcamp.collection_count})
          </button>
        )}
        <button
          class={`tab ${tab === "denylist" ? "active" : ""}`}
          onClick={() => setTab("denylist")}
        >
          denylist ({denylist.length})
        </button>
        <button
          class={`tab ${tab === "events" ? "active" : ""}`}
          onClick={() => setTab("events")}
        >
          activity log
        </button>
      </div>

      {tab === "albums" && (
        <>
          <div class="toolbar">
            <input
              placeholder="filter artist or album..."
              value={searchQuery}
              onInput={(e) => setSearchQuery((e.target as HTMLInputElement).value)}
            />
            <select
              value={statusFilter}
              onChange={(e) => setStatusFilter((e.target as HTMLSelectElement).value)}
            >
              <option value="all">all statuses</option>
              <option value="wanted">wanted</option>
              <option value="searching">searching</option>
              <option value="downloading">downloading</option>
              <option value="importing">importing</option>
              <option value="backoff">backoff</option>
              <option value="failed">failed</option>
              <option value="imported">imported</option>
              <option value="ignored">ignored</option>
            </select>
          </div>

          <div class="table-wrap">
            <table>
              <thead>
                <tr>
                  <th>artist / album</th>
                  <th>status</th>
                  <th>tracks</th>
                  <th>attempts</th>
                  <th>next eligible</th>
                  <th>last note</th>
                </tr>
              </thead>
              <tbody>
                {albums.length === 0 ? (
                  <tr>
                    <td colSpan={6} class="muted">
                      no albums match current filter
                    </td>
                  </tr>
                ) : (
                  albums.map((a) => (
                    <tr
                      key={a.lidarr_album_id}
                      class="clickable"
                      onClick={() => setSelectedAlbumId(a.lidarr_album_id)}
                    >
                      <td>
                        <div>
                          <strong>{a.artist_name}</strong> — {a.album_title}
                        </div>
                        {a.manual_priority && (
                          <span style={{ color: "var(--accent)", fontSize: "12px" }}>
                            priority queued
                          </span>
                        )}
                      </td>
                      <td>
                        <span class={`badge ${a.status}`}>{a.status}</span>
                      </td>
                      <td class="num">{a.track_count}</td>
                      <td class="num">{a.search_attempts}</td>
                      <td class="num">
                        {a.next_eligible_at
                          ? new Date(a.next_eligible_at).toLocaleString()
                          : "now"}
                      </td>
                      <td class="muted path">{a.last_error ?? "—"}</td>
                    </tr>
                  ))
                )}
              </tbody>
            </table>
          </div>
        </>
      )}

      {tab === "downloads" && (
        <div class="table-wrap">
          <table>
            <thead>
              <tr>
                <th>album</th>
                <th>source / peer</th>
                <th>status</th>
                <th>progress</th>
                <th>started</th>
                <th>action</th>
              </tr>
            </thead>
            <tbody>
              {downloads.length === 0 ? (
                <tr>
                  <td colSpan={6} class="muted">
                    no downloads yet
                  </td>
                </tr>
              ) : (
                downloads.map((d) => {
                  const pct =
                    d.bytes_total > 0
                      ? Math.min(100, Math.round((d.bytes_transferred / d.bytes_total) * 100))
                      : d.status === "imported"
                        ? 100
                        : 0;
                  const canReimport =
                    d.status === "failed" || d.status === "completed";
                  return (
                    <tr key={d.id}>
                      <td>
                        <div>
                          {d.artist_name || d.album_title
                            ? `${d.artist_name} — ${d.album_title}`
                            : d.directory}
                        </div>
                        {d.error_message && (
                          <div class="path" style={{ color: "var(--err)", fontSize: "12px" }}>
                            {d.error_message}
                          </div>
                        )}
                      </td>
                      <td>
                        <span class={`badge ${d.source}`}>{d.source}</span>
                        {d.username && d.username !== d.source && (
                          <>
                            {" "}
                            <span>{d.username}</span>
                          </>
                        )}
                        <div class="muted path">
                          {d.directory.startsWith("https://bandcamp.com/download?")
                            ? "bandcamp collection"
                            : d.directory}
                        </div>
                      </td>
                      <td>
                        <span class={`badge ${d.status}`}>{d.status}</span>
                      </td>
                      <td>
                        {d.bytes_total > 0 ? (
                          <div>
                            <div class="progress-bar">
                              <div class="progress-fill" style={{ width: `${pct}%` }} />
                            </div>
                            <div class="muted num">
                              {pct}% ({(d.bytes_transferred / 1e6).toFixed(1)} /{" "}
                              {(d.bytes_total / 1e6).toFixed(1)} MB)
                            </div>
                          </div>
                        ) : (
                          <span class="muted">—</span>
                        )}
                      </td>
                      <td class="num">{new Date(d.started_at).toLocaleString()}</td>
                      <td>
                        {canReimport && (
                          <button
                            onClick={async () => {
                              try {
                                await api.reimportDownload(d.id);
                                showToast(`reimporting ${d.album_title}`);
                                refresh();
                              } catch (e) {
                                showToast(`reimport failed: ${e}`);
                              }
                            }}
                          >
                            reimport
                          </button>
                        )}
                      </td>
                    </tr>
                  );
                })
              )}
            </tbody>
          </table>
        </div>
      )}

      {tab === "bandcamp" && (
        <>
          <div class="toolbar">
            <input
              placeholder="search your bandcamp collection..."
              value={bandcampQuery}
              onInput={(e) => {
                setBandcampQuery((e.target as HTMLInputElement).value);
                setBandcampPage(0);
              }}
            />
            <div class="actions" style={{ marginLeft: "auto", alignItems: "center" }}>
              <span class="muted">
                page {bandcampPage + 1} / {Math.max(1, Math.ceil(bandcampTotal / bandcampPageSize))} ({bandcampTotal} albums)
              </span>
              <button
                disabled={bandcampPage === 0}
                onClick={() => setBandcampPage((p) => Math.max(0, p - 1))}
              >
                prev
              </button>
              <button
                disabled={(bandcampPage + 1) * bandcampPageSize >= bandcampTotal}
                onClick={() => setBandcampPage((p) => p + 1)}
              >
                next
              </button>
            </div>
          </div>

          <div class="table-wrap">
            <table>
              <thead>
                <tr>
                  <th>artist / album</th>
                  <th>tracks</th>
                  <th>library</th>
                  <th>action</th>
                </tr>
              </thead>
              <tbody>
                {bandcampItems.length === 0 ? (
                  <tr>
                    <td colSpan={4} class="muted">
                      no bandcamp albums match
                    </td>
                  </tr>
                ) : (
                  bandcampItems.map((it) => (
                    <tr key={it.item_key}>
                      <td>
                        <div>
                          <strong>{it.band_name}</strong> —{" "}
                          {it.item_url ? (
                            <a
                              href={it.item_url}
                              target="_blank"
                              rel="noopener noreferrer"
                              style={{ color: "var(--text)" }}
                            >
                              {it.album_title}
                            </a>
                          ) : (
                            it.album_title
                          )}
                        </div>
                        <div class="muted path">{it.library_path}</div>
                      </td>
                      <td class="num">{it.num_tracks ?? "—"}</td>
                      <td>
                        <div class="actions">
                          {it.is_preorder && <span class="badge searching">preorder</span>}
                          {it.in_library ? (
                            <span class="badge imported">in library</span>
                          ) : (
                            <span class="badge backoff">not pulled</span>
                          )}
                        </div>
                      </td>
                      <td>
                        <div class="actions">
                          <button
                            class={it.in_library ? "" : "primary"}
                            onClick={async () => {
                              try {
                                await api.pullBandcamp(it.item_key, "lidarr");
                                showToast(`pulling ${it.album_title} via lidarr`);
                              } catch (e) {
                                showToast(`pull failed: ${e}`);
                              }
                            }}
                          >
                            pull via lidarr
                          </button>
                          <button
                            onClick={async () => {
                              try {
                                const res = await api.pullBandcamp(it.item_key, "direct");
                                showToast(`pulling directly to ${res.destination}`);
                              } catch (e) {
                                showToast(`pull failed: ${e}`);
                              }
                            }}
                          >
                            {it.in_library ? "re-pull direct" : "pull direct"}
                          </button>
                        </div>
                      </td>
                    </tr>
                  ))
                )}
              </tbody>
            </table>
          </div>

          <div class="toolbar" style={{ marginTop: "12px", justifyContent: "flex-end" }}>
            <div class="actions" style={{ alignItems: "center" }}>
              <span class="muted">
                page {bandcampPage + 1} / {Math.max(1, Math.ceil(bandcampTotal / bandcampPageSize))} ({bandcampTotal} albums)
              </span>
              <button
                disabled={bandcampPage === 0}
                onClick={() => {
                  setBandcampPage((p) => Math.max(0, p - 1));
                  window.scrollTo({ top: 0, behavior: "smooth" });
                }}
              >
                prev
              </button>
              <button
                disabled={(bandcampPage + 1) * bandcampPageSize >= bandcampTotal}
                onClick={() => {
                  setBandcampPage((p) => p + 1);
                  window.scrollTo({ top: 0, behavior: "smooth" });
                }}
              >
                next
              </button>
            </div>
          </div>
        </>
      )}

      {tab === "denylist" && (
        <>
          <form class="inline-form" onSubmit={submitDenylist}>
            <select
              value={denyKind}
              onChange={(e) => setDenyKind((e.target as HTMLSelectElement).value)}
            >
              <option value="user">user</option>
              <option value="directory">directory</option>
            </select>
            <input
              placeholder="soulseek username"
              value={denyUser}
              onInput={(e) => setDenyUser((e.target as HTMLInputElement).value)}
            />
            {denyKind === "directory" && (
              <input
                placeholder="remote directory"
                value={denyDir}
                onInput={(e) => setDenyDir((e.target as HTMLInputElement).value)}
              />
            )}
            <input
              placeholder="reason (optional)"
              value={denyReason}
              onInput={(e) => setDenyReason((e.target as HTMLInputElement).value)}
            />
            <button class="primary" type="submit">
              add entry
            </button>
          </form>

          <div class="table-wrap">
            <table>
              <thead>
                <tr>
                  <th>kind</th>
                  <th>username</th>
                  <th>directory</th>
                  <th>reason</th>
                  <th></th>
                </tr>
              </thead>
              <tbody>
                {denylist.length === 0 ? (
                  <tr>
                    <td colSpan={5} class="muted">
                      denylist is empty
                    </td>
                  </tr>
                ) : (
                  denylist.map((entry) => (
                    <tr key={entry.id}>
                      <td>{entry.kind}</td>
                      <td>{entry.username}</td>
                      <td class="muted path">{entry.directory ?? "—"}</td>
                      <td class="muted">{entry.reason}</td>
                      <td>
                        <button
                          class="danger"
                          onClick={async () => {
                            await api.deleteDenylist(entry.id);
                            showToast("removed from denylist");
                            refresh();
                          }}
                        >
                          remove
                        </button>
                      </td>
                    </tr>
                  ))
                )}
              </tbody>
            </table>
          </div>
        </>
      )}

      {tab === "events" && (
        <div class="table-wrap">
          <table>
            <thead>
              <tr>
                <th>time</th>
                <th>level</th>
                <th>message</th>
              </tr>
            </thead>
            <tbody>
              {events.map((ev) => (
                <tr key={ev.id}>
                  <td class="num">
                    {new Date(ev.created_at).toLocaleString()}
                  </td>
                  <td>
                    <span
                      class={`badge ${
                        ev.level === "error"
                          ? "failed"
                          : ev.level === "warn"
                            ? "downloading"
                            : "wanted"
                      }`}
                    >
                      {ev.level}
                    </span>
                  </td>
                  <td class="path">{ev.message}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}

      {selectedAlbumId !== null && (
        <AlbumModal
          albumId={selectedAlbumId}
          tidalEnabled={Boolean(status?.tidal.enabled)}
          refreshTick={wsTick}
          onClose={() => setSelectedAlbumId(null)}
          onToast={showToast}
          onMutated={refresh}
        />
      )}

      {toast && <div class="toast">{toast}</div>}
    </div>
  );
}
