export interface ServiceHealth {
  connected: boolean;
  detail: string | null;
}

export interface TidalHealth {
  enabled: boolean;
  auth_present: boolean;
  tiddl_bin: string;
  quality: string;
  error: string | null;
}

export interface BandcampHealth {
  enabled: boolean;
  cookie_present: boolean;
  collection_count: number;
  last_sync: string | null;
  error: string | null;
}

export interface BandcampCollectionEntry {
  item_key: string;
  band_name: string;
  album_title: string;
  item_url: string | null;
  num_tracks: number | null;
  is_preorder: boolean;
  in_library: boolean;
  library_path: string;
}

export interface TidalRateLimitStatus {
  circuit_open: boolean;
  circuit_open_until: string | null;
  consecutive_failures: number;
  downloads_last_hour: number;
  max_downloads_per_hour: number;
  downloads_last_day: number;
  max_downloads_per_day: number;
  active_downloads: number;
  max_concurrent_downloads: number;
  ready: boolean;
  block_reason: string | null;
}

export interface RateLimitStatus {
  paused: boolean;
  circuit_open: boolean;
  circuit_open_until: string | null;
  consecutive_failures: number;
  searches_last_hour: number;
  max_searches_per_hour: number;
  searches_last_day: number;
  max_searches_per_day: number;
  next_allowed_at: string | null;
  ready_for_slskd: boolean;
  block_reason: string | null;
  tidal: TidalRateLimitStatus;
}

export interface StatusCounts {
  wanted: number;
  searching: number;
  downloading: number;
  importing: number;
  imported: number;
  backoff: number;
  ignored: number;
  failed: number;
  total: number;
}

export interface SystemStatusResponse {
  lidarr: ServiceHealth;
  slskd: ServiceHealth;
  tidal: TidalHealth;
  bandcamp: BandcampHealth;
  rate_limit: RateLimitStatus;
  counts: StatusCounts | null;
  active_downloads: number;
  max_concurrent_downloads: number;
  sources: string[];
  discord_configured: boolean;
}

export interface TrackInfo {
  title: string;
  track_number: number;
  disc_number: number;
  duration_ms: number | null;
}

export interface AlbumRecord {
  lidarr_album_id: number;
  lidarr_artist_id: number;
  artist_name: string;
  album_title: string;
  release_date: string | null;
  track_count: number;
  status: string;
  search_attempts: number;
  last_searched_at: string | null;
  next_eligible_at: string | null;
  manual_priority: boolean;
  last_error: string | null;
  tracks: TrackInfo[];
  updated_at: string;
  created_at: string;
}

export interface CandidateFile {
  filename: string;
  size: number;
}

export interface ScoreBreakdown {
  format_score: number;
  track_match_score: number;
  track_count_score: number;
  speed_score: number;
  slot_score: number;
  queue_penalty: number;
  total: number;
}

export interface CandidateRecord {
  id: number;
  lidarr_album_id: number;
  search_id: number;
  source: string;
  username: string;
  directory: string;
  external_id: string | null;
  files: CandidateFile[];
  score: number;
  score_breakdown: ScoreBreakdown;
  format_summary: string;
  track_match_ratio: number;
  matched_tracks: number;
  total_files: number;
  total_bytes: number;
  upload_speed: number;
  queue_length: number;
  has_free_slot: boolean;
  selected: boolean;
  rejected_reason: string | null;
  created_at: string;
}

export interface SearchHistoryRecord {
  id: number;
  lidarr_album_id: number;
  source: string;
  query: string;
  external_search_id: string | null;
  started_at: string;
  completed_at: string | null;
  response_count: number;
  candidate_count: number;
  outcome: string;
  error_message: string | null;
}

export interface AlbumDetailResponse {
  album: AlbumRecord;
  candidates: CandidateRecord[];
  searches: SearchHistoryRecord[];
}

export interface DownloadRecord {
  id: number;
  lidarr_album_id: number;
  artist_name: string;
  album_title: string;
  candidate_id: number | null;
  source: string;
  username: string;
  directory: string;
  external_id: string | null;
  files: CandidateFile[];
  status: string;
  bytes_total: number;
  bytes_transferred: number;
  import_path: string | null;
  lidarr_command_id: number | null;
  started_at: string;
  last_progress_at: string;
  completed_at: string | null;
  error_message: string | null;
}

export interface DenylistEntry {
  id: number;
  kind: string;
  username: string;
  directory: string | null;
  reason: string;
  created_at: string;
}

export interface EventRecord {
  id: number;
  level: string;
  album_id: number | null;
  message: string;
  created_at: string;
}
