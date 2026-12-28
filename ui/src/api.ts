import type {
  AlbumDetailResponse,
  AlbumRecord,
  BandcampCollectionEntry,
  DenylistEntry,
  DownloadRecord,
  EventRecord,
  SystemStatusResponse,
} from "./types";

async function req<T>(url: string, init?: RequestInit): Promise<T> {
  const res = await fetch(url, {
    headers: { "Content-Type": "application/json" },
    ...init,
  });
  if (!res.ok) {
    const text = await res.text();
    throw new Error(text || `${res.status} ${res.statusText}`);
  }
  return res.json();
}

export const api = {
  status: () => req<SystemStatusResponse>("/api/status"),
  setPaused: (paused: boolean) =>
    req<{ paused: boolean }>("/api/pause", {
      method: "POST",
      body: JSON.stringify({ paused }),
    }),
  resetCircuit: () => req<{ ok: boolean }>("/api/circuit/reset", { method: "POST" }),
  triggerSync: () => req<{ ok: boolean }>("/api/sync", { method: "POST" }),
  triggerBandcampSync: () => req<{ ok: boolean }>("/api/bandcamp/sync", { method: "POST" }),
  bandcampCollection: (q: string, limit = 50, offset = 0) => {
    const params = new URLSearchParams();
    if (q.trim()) params.set("q", q.trim());
    params.set("limit", String(limit));
    params.set("offset", String(offset));
    return req<{ items: BandcampCollectionEntry[]; total: number; limit: number; offset: number }>(
      `/api/bandcamp/collection?${params.toString()}`
    );
  },
  pullBandcamp: (item_key: string, mode: "direct" | "lidarr" = "direct") =>
    req<{ ok: boolean; destination: string }>("/api/bandcamp/pull", {
      method: "POST",
      body: JSON.stringify({ item_key, mode }),
    }),
  albums: (status: string, q: string) => {
    const params = new URLSearchParams();
    if (status && status !== "all") params.set("status", status);
    if (q.trim()) params.set("q", q.trim());
    params.set("limit", "200");
    return req<{ albums: AlbumRecord[] }>(`/api/albums?${params.toString()}`);
  },
  albumDetail: (id: number) => req<AlbumDetailResponse>(`/api/albums/${id}`),
  queueAlbumSearch: (id: number) =>
    req<{ ok: boolean }>(`/api/albums/${id}/search`, { method: "POST" }),
  resetAlbum: (id: number) =>
    req<{ ok: boolean }>(`/api/albums/${id}/reset`, { method: "POST" }),
  ignoreAlbum: (id: number, ignored: boolean) =>
    req<{ ok: boolean }>(`/api/albums/${id}/ignore`, {
      method: "POST",
      body: JSON.stringify({ ignored }),
    }),
  grabTidalManual: (albumId: number, target: string) =>
    req<{ download_id: number }>(`/api/albums/${albumId}/tidal`, {
      method: "POST",
      body: JSON.stringify({ target }),
    }),
  grabCandidate: (candidateId: number) =>
    req<{ download_id: number }>(`/api/candidates/${candidateId}/grab`, {
      method: "POST",
    }),
  downloads: (activeOnly = false) =>
    req<{ downloads: DownloadRecord[] }>(
      `/api/downloads?active_only=${activeOnly ? "true" : "false"}`
    ),
  reimportDownload: (id: number) =>
    req<{ command_id: number }>(`/api/downloads/${id}/reimport`, { method: "POST" }),
  denylist: () => req<{ denylist: DenylistEntry[] }>("/api/denylist"),
  addDenylist: (kind: string, username: string, directory: string, reason: string) =>
    req<{ ok: boolean }>("/api/denylist", {
      method: "POST",
      body: JSON.stringify({
        kind,
        username,
        directory: directory.trim() || null,
        reason: reason.trim() || null,
      }),
    }),
  deleteDenylist: (id: number) =>
    req<{ ok: boolean }>(`/api/denylist/${id}`, { method: "DELETE" }),
  events: () => req<{ events: EventRecord[] }>("/api/events"),
  testNotification: () => req<{ ok: boolean }>("/api/notifications/test", { method: "POST" }),
};
