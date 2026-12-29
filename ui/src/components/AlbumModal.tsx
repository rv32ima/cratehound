import { useEffect, useState } from "preact/hooks";
import { api } from "../api";
import type { AlbumDetailResponse } from "../types";

interface Props {
  albumId: number;
  tidalEnabled: boolean;
  refreshTick: number;
  onClose: () => void;
  onToast: (msg: string) => void;
  onMutated: () => void;
}

export function AlbumModal({
  albumId,
  tidalEnabled,
  refreshTick,
  onClose,
  onToast,
  onMutated,
}: Props) {
  const [detail, setDetail] = useState<AlbumDetailResponse | null>(null);
  const [tidalInput, setTidalInput] = useState("");
  const [busy, setBusy] = useState(false);

  const load = async () => {
    try {
      const data = await api.albumDetail(albumId);
      setDetail(data);
    } catch (e) {
      onToast(`failed to load album: ${e}`);
    }
  };

  useEffect(() => {
    load();
  }, [albumId, refreshTick]);

  if (!detail) {
    return (
      <div class="modal-backdrop" onClick={onClose}>
        <div class="modal" onClick={(e) => e.stopPropagation()}>
          <div class="muted">loading album...</div>
        </div>
      </div>
    );
  }

  const { album, candidates, searches } = detail;

  const runAction = async (fn: () => Promise<unknown>, okMsg: string) => {
    setBusy(true);
    try {
      await fn();
      onToast(okMsg);
      await load();
      onMutated();
    } catch (e) {
      onToast(`error: ${e}`);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div class="modal-backdrop" onClick={onClose}>
      <div class="modal" onClick={(e) => e.stopPropagation()}>
        <div class="modal-head">
          <div>
            <h2>
              {album.artist_name} — {album.album_title}
            </h2>
            <div class="muted" style={{ marginTop: "4px" }}>
              lidarr #{album.lidarr_album_id} · {album.track_count} tracks · attempts:{" "}
              {album.search_attempts} ·{" "}
              <span class={`badge ${album.status}`}>{album.status}</span>
            </div>
            {album.last_error && (
              <div class="path" style={{ color: "var(--err)", marginTop: "6px", fontSize: "12px" }}>
                {album.last_error}
              </div>
            )}
          </div>
          <button onClick={onClose}>close</button>
        </div>

        <div class="actions">
          <button
            class="primary"
            disabled={busy}
            onClick={() =>
              runAction(() => api.queueAlbumSearch(album.lidarr_album_id), "queued for priority search")
            }
          >
            queue search
          </button>
          <button
            disabled={busy}
            onClick={() =>
              runAction(() => api.resetAlbum(album.lidarr_album_id), "backoff reset")
            }
          >
            reset backoff
          </button>
          <button
            disabled={busy}
            onClick={() =>
              runAction(
                () => api.ignoreAlbum(album.lidarr_album_id, album.status !== "ignored"),
                album.status === "ignored" ? "unignored album" : "ignored album"
              )
            }
          >
            {album.status === "ignored" ? "unignore" : "ignore"}
          </button>
          <a
            href={`https://bandcamp.com/search?q=${encodeURIComponent(
              `${album.artist_name} ${album.album_title}`
            )}&item_type=a`}
            target="_blank"
            rel="noopener noreferrer"
            style={{ textDecoration: "none" }}
          >
            <button type="button">buy on bandcamp</button>
          </a>
        </div>

        {tidalEnabled && (
          <>
            <div class="section-title">manual tidal grab (tiddl)</div>
            <form
              class="inline-form"
              onSubmit={(e) => {
                e.preventDefault();
                if (!tidalInput.trim()) return;
                runAction(
                  () => api.grabTidalManual(album.lidarr_album_id, tidalInput),
                  "started tiddl download"
                );
              }}
            >
              <input
                style={{ flex: 1 }}
                placeholder="paste tidal album url or id (e.g. https://tidal.com/album/103805723)"
                value={tidalInput}
                onInput={(e) => setTidalInput((e.target as HTMLInputElement).value)}
              />
              <button class="primary" type="submit" disabled={busy || !tidalInput.trim()}>
                grab via tiddl
              </button>
            </form>
          </>
        )}

        <div class="section-title">
          cached candidates ({candidates.length}) — grab without re-searching
        </div>
        {candidates.length === 0 ? (
          <div class="muted">no cached candidates yet</div>
        ) : (
          <div class="table-wrap">
            <table>
              <thead>
                <tr>
                  <th>source</th>
                  <th>peer / release</th>
                  <th>format</th>
                  <th>match</th>
                  <th>score</th>
                  <th>action</th>
                </tr>
              </thead>
              <tbody>
                {candidates.map((c) => (
                  <tr key={c.id}>
                    <td>
                      <span class={`badge ${c.source}`}>{c.source}</span>
                    </td>
                    <td>
                      <div>{c.username}</div>
                      <div class="muted path">{c.directory}</div>
                      {c.rejected_reason && (
                        <div class="path" style={{ color: "var(--err)", fontSize: "12px" }}>
                          rejected: {c.rejected_reason}
                        </div>
                      )}
                    </td>
                    <td>
                      {c.format_summary}
                      <div class="muted">
                        {c.total_files} files
                        {c.total_bytes > 0 ? ` · ${(c.total_bytes / 1e6).toFixed(1)} MB` : ""}
                      </div>
                    </td>
                    <td class="num">
                      {(c.track_match_ratio * 100).toFixed(0)}%
                      {c.source === "slskd" && (
                        <div class="muted">
                          {(c.upload_speed / 1e6).toFixed(2)} MB/s · q:{c.queue_length}
                          {c.has_free_slot ? " · free" : ""}
                        </div>
                      )}
                    </td>
                    <td class="num">{c.score.toFixed(1)}</td>
                    <td>
                      <button
                        class={c.selected ? "primary" : ""}
                        disabled={busy}
                        onClick={() =>
                          runAction(
                            () => api.grabCandidate(c.id),
                            `grabbed candidate from ${c.username}`
                          )
                        }
                      >
                        {c.selected ? "re-grab" : "grab"}
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}

        <div class="section-title">search history ({searches.length})</div>
        {searches.length === 0 ? (
          <div class="muted">never searched</div>
        ) : (
          <div class="table-wrap">
            <table>
              <thead>
                <tr>
                  <th>when</th>
                  <th>source</th>
                  <th>query</th>
                  <th>results</th>
                  <th>outcome</th>
                </tr>
              </thead>
              <tbody>
                {searches.map((s) => (
                  <tr key={s.id}>
                    <td class="num">{new Date(s.started_at).toLocaleString()}</td>
                    <td>
                      <span class={`badge ${s.source}`}>{s.source}</span>
                    </td>
                    <td class="path">{s.query}</td>
                    <td class="num">
                      {s.response_count} resp / {s.candidate_count} cand
                    </td>
                    <td class="path">
                      {s.outcome}
                      {s.error_message ? ` (${s.error_message})` : ""}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>
    </div>
  );
}
