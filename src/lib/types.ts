export type Theme = 'system' | 'light' | 'dark';
export type EnergyProfile = 'eco' | 'balanced' | 'performance';
export type ClockFormat = '12h' | '24h';
/** Months after publication when a notice moves to 휴지통; 0 never. */
export type AutoTrashMonths = 0 | 1 | 3 | 6 | 12 | 24;
export interface StudiumRoom { id: string; name: string; label: string; capacity: number }
export interface StudiumPreferences { room_ids: string[]; view_room: string }
export interface StudiumAlertRule { enabled: boolean; kind: 'remaining' | 'preferred'; minimum: number; version: number }
export interface StudiumMiniStatus { open: boolean; always_on_top: boolean }
/**
 * studium_mini_show_main's optional argument: focus (the mini window's 집중 화면 열기) also raises
 * studium://open-focus (no payload) in the main window while 집중과 함께 쓰기, the planner and studium are on.
 */
export type StudiumMainTarget = 'focus';
export interface StudiumSeatPoint { number: number; x: number; y: number }
export interface StudiumSeatLayout { width: number; height: number; points: StudiumSeatPoint[] }
export interface StudiumSeatData {
  total: number;
  used: number;
  remaining: number;
  source_time: string;
  seat_numbers: number[] | null;
  source_url: string;
  layout: StudiumSeatLayout | null;
  layout_error: string | null;
}
export interface StudiumRoomState {
  room_id: string;
  status: 'not_checked' | 'loading' | 'ready' | 'count_only' | 'failed' | 'cancelled';
  result: StudiumSeatData | null;
  error: string | null;
  checked_at: string | null;
}
export interface StudiumSnapshot {
  rooms: StudiumRoom[];
  preferences: StudiumPreferences;
  job_id: number | null;
  running: boolean;
  results: StudiumRoomState[];
  automatic: { active: boolean; interval_minutes: number; next_check_at: string | null; error: string | null };
  favorites: Record<string, number[]>;
  alert_rules: Record<string, StudiumAlertRule>;
  alert_error: string | null;
  /**
   * 집중과 함께 쓰기 (off by default, saved with studium_save_focus(enabled)). While it, the planner and studium
   * are on, a block reminder carries the display room's seat line from a check the user made in the last ten
   * minutes; nothing it turns on requests seats.
   */
  focus: boolean;
}
export interface PersonalizationProfile {
  university: string;
  department: string;
  study_level: string;
}
export interface PersonalInterest {
  id: number;
  name: string;
  aliases: string[];
  priority: number;
  polarity: 'positive' | 'negative';
  origin: 'explicit' | 'learned';
  evidence_count: number;
  evidence_summary: string | null;
  updated_at: string;
}
export interface PersonalizationSnapshot {
  profile: PersonalizationProfile;
  interests: PersonalInterest[];
  learning_enabled: boolean;
}
export interface PersonalizedRecommendation {
  item: DocumentItem;
  reasons: string[];
  feedback: string | null;
}
export interface PersonalizationRecommendations {
  items: PersonalizedRecommendation[];
  has_preferences: boolean;
}
export interface PersonalInterestInput {
  id: number | null;
  name: string;
  aliases: string[];
  priority: number;
  polarity: 'positive' | 'negative';
}

export interface Settings {
  theme: Theme;
  energy_profile: EnergyProfile;
  interests: string;
  clock_format: ClockFormat;
  auto_trash_months: AutoTrashMonths;
}
export type NotificationSensitivity = 'important' | 'interested' | 'all';
export interface QuietHours { enabled: boolean; start: string; end: string }
export interface ProactiveSettings {
  close_to_background: boolean;
  launch_at_login: boolean;
  start_hidden: boolean;
  scheduler_enabled: boolean;
  scheduler_paused: boolean;
  /** 0 selects the energy-profile default; 15..720 selects an explicit interval in minutes. */
  scheduler_interval_minutes: number;
  scheduler_retry_minutes: number;
  notifications_enabled: boolean;
  notification_sensitivity: NotificationSensitivity;
  quiet_hours: QuietHours;
  /**
   * 블록 시작 전 알림: announce a planner block from ten minutes before it starts (off by default).
   * A click raises planner://block-reminder-clicked with the block id; the planner_block_reminder_activation
   * command returns a click that arrived before the window listened.
   */
  block_reminders: boolean;
  /**
   * 다시 맞추기 제안 자동으로 찾기 (설정 › 계획): look for 다시 맞추기 proposals every five minutes while the app is
   * open (off by default). Needs only the planner extension, not notifications.
   */
  replan_detection: boolean;
  /**
   * 다시 맞추기 제안 알림: announce once each proposal detection found (off by default). A click raises
   * planner://replan-alert-clicked with the proposal id; the planner_replan_alert_activation command returns a
   * click that arrived before the window listened.
   */
  replan_alerts: boolean;
  updated_at: string;
}
export interface SchedulerStatus {
  enabled: boolean;
  paused: boolean;
  interval_minutes: number;
  retry_minutes: number;
  notifications_enabled: boolean;
  notification_sensitivity: NotificationSensitivity;
  quiet_hours: QuietHours;
  pending_events: number;
  due_tasks: number;
  next_task_at: string | null;
  last_run_at: string | null;
  last_outcome: 'success' | 'partial' | 'failure' | 'skipped' | 'cancelled' | null;
  last_error: string | null;
  consecutive_failures: number;
}
export type ProactiveEventState = 'pending' | 'claimed' | 'attempted' | 'deferred' | 'delivered' | 'suppressed' | 'failed';
export interface ProactiveHistoryItem {
  id: number;
  document_id: number;
  revision_id: number;
  event_type: 'new' | 'revision';
  state: ProactiveEventState;
  attempt_count: number;
  claimed_at: string | null;
  last_attempt_at: string | null;
  deferred_until: string | null;
  delivered_at: string | null;
  error: string | null;
  reason: string | null;
  created_at: string;
  updated_at: string;
  title: string;
  category: string | null;
  source_id: string;
}
export interface ProactiveSnapshot {
  settings: ProactiveSettings;
  scheduler: SchedulerStatus;
  history: ProactiveHistoryItem[];
  notification_permission: 'unknown';
  pending_activation: ProactiveActivation | null;
}
export type NotificationAuthorization = 'granted' | 'denied' | 'not_determined' | 'unknown' | 'unavailable';
/**
 * notification_schedule_status: what the OS holds of the app's scheduled notifications. Only the
 * Android app hands todo and block reminders to the OS ahead of time (a week, at most 64), so they
 * come with the app closed; `supported` is false on the desktop, which sends them while it runs.
 * `exact` is false on an Android 12+ phone that refuses exact alarms (they can come a few
 * minutes late) and null where it does not apply or cannot be read.
 */
export interface NotificationSchedule {
  supported: boolean;
  scheduled: number;
  exact: boolean | null;
}
/** `supported` is false when this OS has no implementation (Linux development builds). */
export type FeatureSupport = { available: boolean; supported: boolean; reason: string | null };
export type PlatformCapabilities = {
  notifications: FeatureSupport;
  restore: FeatureSupport;
  updater: FeatureSupport;
  tray: FeatureSupport;
  autostart: FeatureSupport;
  credentials: FeatureSupport;
  local_ai: FeatureSupport;
  /** The phone's document picker (`files_*`); unsupported on the desktop, which has file dialogs. */
  document_picker: FeatureSupport;
};
/** 백그라운드 계속 실행 on the phone (phone-system.ts); `supported` is false on the desktop. */
export interface BackgroundStatus {
  supported: boolean;
  enabled: boolean;
  running: boolean;
  /** Why Android stopped it while it is on: the six hours a day of Android 15+, or a refused start. */
  stopped: 'timeout' | 'refused' | null;
  stopped_at: string | null;
  /** Hours a day Android lets it run in the background (6 from Android 15), null without a limit. */
  daily_limit_hours: number | null;
  wake_minutes: number;
  wakes: number;
  last_wake_at: string | null;
}
export interface LifecycleStatus {
  close_to_background: boolean;
  start_hidden: boolean;
  launch_at_login: boolean;
  autostart_enabled: boolean | null;
  tray_available: boolean;
}
export interface ProactiveActivation {
  event_id: number;
  document_id: number;
  revision_id: number;
  attempt_count: number;
  event_ids: number[];
}
export interface Extension {
  id: string;
  display_name: string;
  description: string;
  available: boolean;
  enabled: boolean;
}
export interface Snapshot {
  settings: Settings;
  extensions: Extension[];
  storage: { path: string; bytes: number; schema_version: number };
  proactive: ProactiveSettings;
  /** False only for a profile that has not finished or skipped the first-run setup flow. */
  onboarding_completed: boolean;
}
export interface SourceInfo {
  id: string;
  name: string;
  organization: string;
  description: string;
  url: string;
  family: string;
  supported: boolean;
  /** Effective subscription: `selected` with every enclosing group on. */
  subscribed: boolean;
  /** The user's own pick, kept while an enclosing group is off. */
  selected: boolean;
  /** The innermost settings group, or null for an ungrouped source. */
  group: string | null;
  last_attempt: string | null;
  last_success: string | null;
  last_error: string | null;
  next_page: number;
  history_complete: boolean;
  status: string;
  discovered: number;
  archived: number;
  failed: number;
  /** All skipped notices; `skipped` lists only the most recent of them. */
  skipped_count: number;
  skipped: SkippedArticle[];
  /** The extension that owns this source, or null when none maps it. */
  extension: string | null;
  /** Archived notices of this source not yet read. */
  unread: number;
  /** The collector's health for this board from the last accepted feed manifest. */
  feed: FeedBoardHealth | null;
}

export interface FeedBoardHealth {
  last_success_at: string | null;
  consecutive_failures: number;
  /** Listed as failing in the feed pane. */
  failing: boolean;
  history_complete: boolean;
}
export interface SkippedArticle {
  external_id: string;
  url: string;
  reason: string;
  skipped_at: string;
  /** An earlier version is archived and stays readable. */
  archived: boolean;
}
export interface DocumentItem {
  id: number;
  source_id: string;
  /** The board's own id of the notice: a notice-made task's origin is `[source_id, external_id]`. */
  external_id: string;
  source_name: string;
  title: string;
  author: string | null;
  category: string | null;
  published_at: string;
  collected_at: string;
  is_read: boolean;
  saved: boolean;
  historical: boolean;
  snippet: string;
  content_status: string;
  /** In 휴지통: hidden from every list except the trash itself. */
  trashed: boolean;
}
export interface ResourceRecord {
  id: number;
  url: string;
  filename: string;
  kind: 'image' | 'attachment';
  status: string;
  mime: string | null;
  bytes: number | null;
  local_path: string | null;
  sha256: string | null;
  error: string | null;
}
export interface RevisionInfo {
  id: number;
  collected_at: string;
  content_hash: string;
}
export interface DocumentDetail {
  item: DocumentItem;
  canonical_url: string;
  body_html: string;
  body_text: string;
  /** This revision holds only the feed's excerpt; its body has not been fetched from the school. */
  summary_only: boolean;
  /** The school deleted the notice; it stays because it was saved. */
  removed: boolean;
  revision_id: number;
  revisions: RevisionInfo[];
  resources: ResourceRecord[];
}
export interface CatalogEntry {
  id: string; name: string; parameters: string; quantization: string;
  bytes: number; memory_bytes: number; description: string; use_case: string;
  repository: string; revision: string; filename: string; sha256: string; license: string;
  compatibility: 'verified' | 'available' | 'experimental' | 'unsupported'; reason: string | null;
  /** Every offered entry is an `embedding` model that classifies notices. */
  kind?: 'embedding';
  /** Pooling mode for an embedding entry. */
  pooling?: string | null;
  embedding_dim?: number | null;
}
export interface AiModel {
  id: string; catalog_id: string | null; name: string; ownership: 'managed' | 'external';
  /** `generation` rows are retired generation models (summaries, #226) the user has not removed yet. */
  kind?: 'generation' | 'embedding'; path: string;
  storage_directory?: string | null;
  sha256: string | null; expected_sha256: string | null; expected_bytes: number | null; bytes: number;
  source_revision: string | null; source_filename: string | null; status: string;
  downloaded_bytes: number; resume_etag: string | null; error: string | null; created_at: string; updated_at: string;
}
export interface AiPreferences {
  model_directory: string | null;
  embedding_model_id: string | null;
  classification_enabled: boolean;
}
export interface AiClassification {
  document_id: number; revision_id: number; category: string;
  low_confidence: boolean;
}
export interface SimilarNotice {
  document_id: number; source_id: string; source_name: string; title: string;
  published_at: string; duplicate: boolean;
}
export interface DuplicateNotices { document_id: number; duplicates: SimilarNotice[] }
export interface AiSnapshot {
  catalog: CatalogEntry[]; models: AiModel[]; preferences: AiPreferences;
  classification: { state: 'idle' | 'classifying' | 'waiting' | 'disabled' | 'failed' | string; processed: number; detail?: string | null };
  hardware: { os: string; arch: string; ram_bytes: number; disk_available_bytes: number; backend: string };
  model_storage: { directory: string; custom: boolean; available_bytes: number | null; error: string | null };
  busy: boolean;
}
export interface ArchiveQuery {
  query: string;
  source_id: string | null;
  /** The boards placed directly in this settings group; exclusive with `source_id`. */
  group_id: string | null;
  category: string | null;
  /** A local AI category; unclassified notices never match. */
  ai_category: string | null;
  saved_only: boolean;
  unread_only: boolean;
  /** Lists 휴지통 instead of the notices outside it. */
  trashed: boolean;
  ascending: boolean;
  /** The 기회 page: opportunity categories only, nearest open deadline first; `ascending` is ignored. */
  opportunities?: boolean;
  /** With `opportunities`, also lists notices whose deadlines have all passed. */
  include_closed?: boolean;
  offset: number;
  limit: number | null;
}
export interface ArchivePage {
  items: DocumentItem[];
  total: number;
  categories: string[];
  /** Relevance search only: notices found by meaning that match no search term. */
  meaning_only?: number[];
  /** Relevance search only: whether the local embedding model took part. */
  semantic?: boolean;
  /** AI category counts under the other filters; absent without the AI extension or an installed model. */
  ai_categories?: AiCategoryCounts | null;
  /** `opportunities` only: each listed notice's nearest open deadline, or its latest passed one. */
  deadlines?: ItemDeadline[];
}
/** A deadline found in a notice's text, shown on the 기회 page. */
export interface ItemDeadline { document_id: number; day: string; time: string | null; closed: boolean }
/** `counts` follows the classifier's category order and includes zeros. */
export interface AiCategoryCounts {
  counts: { category: string; count: number }[];
  unclassified: number;
}
export interface ArchiveSummary {
  documents: number;
  unread: number;
  saved: number;
  new_since_sync: number;
  resource_bytes: number;
  trashed: number;
}
/** Boards on different hosts collect at once; `active` lists those collecting now. */
export interface SyncStatus {
  running: boolean;
  mode: string;
  message: string;
  active: ActiveSource[];
}
/** The signed notice feed's sync state, as the feed status and sync commands return it. */
export interface FeedStatus {
  running: boolean;
  /** When the server published the last accepted feed. */
  generated_at: string | null;
  /** The last sync that ended without an error. */
  checked_at: string | null;
  /** The accepted feed is more than three hours old. */
  stale: boolean;
  /** `null` before the first attempt. */
  result: 'ok' | 'offline' | 'failed' | 'update_required' | null;
  error: string | null;
  /** Subscribed boards the server failed on three or more times in a row. */
  failing_boards: FeedBoard[];
}
export interface FeedBoard {
  source_id: string;
  name: string;
  last_success_at: string | null;
  consecutive_failures: number;
}
export interface ActiveSource {
  source_id: string;
  mode: string;
  page: number;
  message: string;
}
/** A nested settings group of boards; off stops every board under it. */
export interface SourceGroup {
  id: string;
  name: string;
  parent: string | null;
  enabled: boolean;
}
export interface SubscribeResult {
  sources: SourceInfo[];
  groups: SourceGroup[];
}

/** A restore this launch finalized; mirrors `backup::RestoreOutcome`. */
export interface RestoreOutcome {
  documents: number;
  resources: number;
  unavailable_resources: number;
  models_needing_reinstall: number;
}
/**
 * backup_previous_data, backup_remove_previous_data (Android only; the desktop refuses): the data
 * finished restores replaced, which the phone removes at a start a week after the newest
 * (`backup/previous.rs`). Times are seconds since the epoch as strings, like a backup's
 * `created_at`; null with nothing left.
 */
export interface RestorePrevious {
  folders: number;
  bytes: number;
  restored_at: string | null;
  removed_after: string | null;
}

// files.rs: the phone's document picker (Android only; the desktop refuses every command).
/**
 * files_export and files_save_resource: whether the person picked a place (false when they closed
 * the picker) and the name the file got there. files_export takes a path files_export_target made,
 * after backup_create or calendar_export wrote it, and removes it whatever happened.
 */
export interface FileSaved {
  saved: boolean;
  name: string | null;
}
/** files_import('backup'): the picked file copied into the app's cache, for backup_inspect and backup_restore; null when the picker was closed. */
export interface FileImported {
  path: string;
  name: string;
  bytes: number;
}

// updater.rs `UpdateInfo` and `AutoCheck` (camelCase).
export type UpdateInfo = { version: string; currentVersion: string; date: string | null; body: string | null };
export type AutoUpdateCheck = { enabled: boolean; available: UpdateInfo | null };

// archive/cybercampus `Status`; the password is never returned.
/** A course's weekly meeting as its eClass course card states it (storage/cybercampus `CourseMeeting`). */
export interface CybercampusMeeting {
  /** ISO weekdays (1 Monday … 7 Sunday), ascending and distinct. */
  weekdays: number[];
  /** `HH:MM` in Korean wall-clock time, the start before the end. */
  start: string;
  end: string;
}
export interface CybercampusCourse {
  course_key: string;
  name: string;
  year: number;
  term: string;
  /** Null when the card states no time or one in another form (an online course, several meetings). */
  meeting: CybercampusMeeting | null;
}
export interface CybercampusStatus {
  id: string | null;
  rejected: boolean;
  courses: CybercampusCourse[];
  /** Only on a device of a Rhythm 계정 (archive/cybercampus/server.rs `ServerView`): no request made. */
  server?: CybercampusServerView;
}
// archive/cybercampus/server.rs `ServerView`.
export interface CybercampusServerView {
  /** The account keeps the eClass login on its server; null until this device has asked since it opened. */
  on_server: boolean | null;
  /** The server's automatic interval (`server_settings`), 30–1440 minutes; null when only 새로고침 starts it. */
  interval_minutes: number | null;
}
// wire/core_jobs.rs `CybercampusState`.
export type CybercampusServerState = 'off' | 'no_login' | 'waiting_for_key' | 'rejected' | 'idle' | 'running';
// wire/core_jobs.rs `CybercampusJob`: the account core's 사이버캠퍼스. Times are RFC 3339.
export interface CybercampusServerJob {
  state: CybercampusServerState;
  /** Why it does not fetch, or why the last fetch failed (Korean, the core's sentence). */
  problem: string | null;
  message: string | null;
  interval_minutes: number | null;
  last_attempt_at: string | null;
  last_success_at: string | null;
}
// archive/cybercampus/server.rs `ServerStatus`: what the server answered just now. The commands
// that return it: cybercampus_server_status, cybercampus_server_hand_over {id?, password?} (the
// given login or the one kept here) and cybercampus_server_take_back {id?, password?} (checked with
// eClass and kept here, or without a login deleted from the server only). cybercampus_server_refresh
// returns a CybercampusServerJob, cybercampus_server_interval {minutes} the interval kept.
export interface CybercampusServerStatus {
  on_server: boolean | null;
  /** False: the server could not be reached; `job` is what it said last. */
  reachable: boolean;
  job: CybercampusServerJob | null;
  interval_minutes: number | null;
}
// storage/cybercampus `CybercampusTask`. Dates are Korean local time,
// `YYYY-MM-DDTHH:MM` or `YYYY-MM-DD`.
export interface CybercampusTask {
  course_key: string;
  course_name: string;
  category: string;
  item_id: string;
  label: string;
  title: string;
  week: number | null;
  opens_at: string | null;
  due_at: string | null;
  late_due_at: string | null;
  status: string | null;
  submitted_at: string | null;
  pending: boolean;
  updated_at: string;
}
// archive/cybercampus/reads: what eClass answers when the person asks; none of it is stored.
/** One weekly meeting (`pages::Slot`): ISO weekdays ascending, `HH:MM` Korean wall-clock times, the room as stated. */
export interface CybercampusSlot {
  weekdays: number[];
  start: string;
  end: string;
  room: string | null;
}
/** `reads::TimetableCourse`: `from_card` when the course card's time (no room) stands in for the front page's. */
export interface CybercampusTimetableCourse {
  course_key: string;
  name: string;
  slots: CybercampusSlot[];
  from_card: boolean;
  /** Why it has no meetings (an online course, an unread form, a course eClass did not let in). */
  skipped: string | null;
}
export interface CybercampusTimetable {
  year: number;
  term: string;
  courses: CybercampusTimetableCourse[];
}
export interface CybercampusMaterialFile {
  name: string;
  size: string | null;
  /** eClass's `efile_download.acl?FILE_SEQ=…` address, passed back to save the file. */
  url: string;
}
export interface CybercampusMaterialPost {
  week: string | null;
  period: string | null;
  title: string;
  files: CybercampusMaterialFile[];
}
/** `reads::Target`: where a notification leads in the app. */
export type CybercampusTarget =
  | { kind: 'notice'; document_id: number }
  | { kind: 'tasks' }
  | { kind: 'materials' }
  | { kind: 'syllabus' }
  | { kind: 'course' };
export interface CybercampusNotification {
  course_key: string;
  course: string;
  kind: string;
  title: string;
  /** As eClass shows it, without a year. */
  posted: string;
  /** `YYYY-MM-DDTHH:MM` Korean wall-clock time, or null in another form. */
  at: string | null;
  read: boolean;
  target: CybercampusTarget;
}
export interface CybercampusSyllabus {
  course_key: string;
  professor: string | null;
  email: string | null;
  /** Sanitized like a notice body, without images. */
  html: string;
  text: string;
  file: { name: string; url: string } | null;
  missing: boolean;
}
export interface CybercampusSavedFile {
  bytes: number;
}

// storage/calendar `CalendarTodo`: a planner task with a due (DECISIONS D4).
// `id` is the task's UUIDv7. `day` (`YYYY-MM-DD`) and `time` (`HH:MM`) are the
// due in the planner owner's time zone; `time` is null for an all-day due.
// `document_id` links a todo made from a notice; it is null while that notice
// is in 휴지통 or after it was deleted.
export interface CalendarTodo {
  id: string;
  title: string;
  day: string;
  time: string | null;
  memo: string;
  done: boolean;
  document_id: number | null;
  // Minutes before `time` (09:00 for an untimed todo); null for no reminder.
  reminder_minutes: number | null;
}
// calendar_export: what the exported `.ics` file holds. While the `planner`
// extension is on it also holds the appointment occurrences and the planned
// blocks of open tasks that end after now and start within 366 days, in UTC,
// the earliest 2,000 together (both 0 while it is off).
export interface CalendarExport {
  todos: number;
  deadlines: number;
  commitments: number;
  blocks: number;
}
export interface TodoInput {
  title: string;
  day: string;
  time: string | null;
  memo: string;
  // Read only on create; editing keeps the link.
  document_id?: number | null;
  reminder_minutes?: number | null;
}
// A prefilled todo form opened from a notice, an AI date or an eClass deadline.
// `caution` says what to check before saving, such as an AI-read date.
export interface TodoPrefill {
  todo: TodoInput;
  caution: string;
}
// A date found in a notice's current text (storage::notice_dates::NoticeDate).
export interface NoticeDate {
  document_id: number;
  ordinal: number;
  title: string;
  day: string;
  // HH:MM, up to 24:00 for "밤 12시".
  time: string | null;
  // The last day and time of a multi-day `date` such as an event over two days.
  end_day: string | null;
  end_time: string | null;
  // The few words before the date in the notice, such as "신청 마감"; may be empty.
  label: string;
  kind: 'deadline' | 'start' | 'date';
}
// Saved notices' dates, plus every notice's deadlines when `all_deadlines` is on.
export interface CalendarNoticeDates {
  all_deadlines: boolean;
  dates: NoticeDate[];
}

// ---- Planner (src-tauri/src/planner) ----
// Payloads of the planner_* commands (src-tauri/src/planner/model.rs).
// Instants are RFC 3339 UTC, local dates `YYYY-MM-DD`, wall-clock times
// `HH:MM` (an end may be `24:00`), versions integers. Commands that change a
// row take the version last read as their `expectedVersion` argument; a stale
// one fails with `version_conflict` (`availability_changed` for the hours).
// Writes fail with `forbidden` while the `planner` extension is off.

/** `ProblemCode` names of the planner core, plus `internal_error`. */
export type PlannerErrorCode =
  | 'validation_failed' | 'version_conflict' | 'availability_changed' | 'constraint_violation'
  | 'idempotency_mismatch' | 'provider_unavailable' | 'llm_unavailable' | 'budget_exceeded'
  | 'dependency_cycle' | 'illegal_transition' | 'approval_in_progress' | 'not_found' | 'forbidden'
  | 'rate_limited' | 'unauthenticated' | 'idempotency_in_progress' | 'active_session_exists'
  | 'session_state_conflict' | 'replan_suppressed' | 'proposal_state_conflict' | 'internal_error';
/** One field to change; `path` names it in the snake_case payload (`title`, `/rules/0/end_local`). */
export interface PlannerIssue { path: string; message: string }
/**
 * What every planner_* command rejects with. `message` is Korean and ready to show.
 * `violations` comes only with `constraint_violation`: the schedule rules an approval broke.
 * `retry_after_sec` comes only with `replan_suppressed`: whole seconds (at least 1) until a 다시 맞추기 request may be made again.
 */
export interface PlannerError {
  code: PlannerErrorCode;
  message: string;
  issues: PlannerIssue[];
  violations?: PlannerViolation[];
  retry_after_sec?: number;
}

export type PlannerTaskStatus = 'todo' | 'in_progress' | 'done';
/** Reminder minutes before the due; an all-day due allows only 0 and 1440. */
export type PlannerReminderMinutes = 0 | 10 | 30 | 60 | 1440;
/** What a task was made from: a notice `[source_id, external_id]` or an eClass task `[course_key, category, item_id]`. */
export type PlannerTaskOrigin =
  | { kind: 'notice'; reference: [string, string] }
  | { kind: 'cybercampus'; reference: [string, string, string] };
/** Shortest and longest single work session, 1–1440 minutes. */
export interface PlannerSession { min_minutes: number; max_minutes: number }
export interface PlannerTask {
  id: string;
  /** The folder; every task without one is in the Inbox. */
  project_id: string;
  title: string;
  description: string | null;
  status: PlannerTaskStatus;
  /** The due instant. For an all-day due it is the start of the next day in the owner's zone: show `due_date` then. */
  due_at: string | null;
  due_all_day: boolean;
  /** The day of an all-day due in the owner's zone; null for a timed due or none. */
  due_date: string | null;
  reminder_minutes: PlannerReminderMinutes | null;
  origin: PlannerTaskOrigin | null;
  /** The notice a `notice` origin names, to open; null while it is in 휴지통, after it was deleted, or for any other origin. */
  document_id: number | null;
  splittable: boolean;
  session: PlannerSession | null;
  /** 1 (highest) to 4. */
  priority: number;
  /** Tasks that must finish first, in the order they were added. */
  depends_on: string[];
  /** The current estimate with its base; null for a task nobody estimated (it cannot be planned until it has one). */
  estimate: PlannerTaskEstimate | null;
  version: number;
  created_at: string;
  updated_at: string;
}
// planner_list_open_tasks takes an optional `dueThrough` (`YYYY-MM-DD`, the
// owner's zone) and returns PlannerTask[]: live tasks not done, by due day
// (all-day first within a day) and time, undated ones last. With the argument
// only those due on that day or before it, overdue ones included (the 오늘까지
// 할 일 count). Reads work while the extension is off.
/** planner_list_tasks argument `query`; every field optional. */
export interface PlannerTaskQuery {
  project_id?: string;
  status?: PlannerTaskStatus;
  /** The previous page's `next_cursor`. */
  cursor?: string;
  /** 1–100, 20 by default. */
  limit?: number;
}
export interface PlannerTaskPage { items: PlannerTask[]; next_cursor: string | null }
/** planner_create_task argument `task`. A due is `due_at` (any RFC 3339 instant) or `due_date` (a whole day), not both. */
export interface PlannerTaskCreate {
  project_id?: string;
  title: string;
  description?: string;
  status?: PlannerTaskStatus;
  due_at?: string;
  due_date?: string;
  reminder_minutes?: PlannerReminderMinutes;
  origin?: PlannerTaskOrigin;
  splittable?: boolean;
  session?: PlannerSession;
  priority?: number;
  depends_on?: string[];
}
/**
 * planner_update_task argument `patch`: only the fields present change. `null`
 * clears a nullable field; `null` in `due_at` or `due_date` clears the due,
 * whichever kind it is, and its reminder.
 */
export interface PlannerTaskPatch {
  project_id?: string;
  title?: string;
  description?: string | null;
  status?: PlannerTaskStatus;
  due_at?: string | null;
  due_date?: string | null;
  reminder_minutes?: PlannerReminderMinutes | null;
  origin?: PlannerTaskOrigin | null;
  splittable?: boolean;
  session?: PlannerSession | null;
  priority?: number;
  depends_on?: string[];
}

/** A weekly window; `weekday` is ISO (1 Monday … 7 Sunday). */
export interface PlannerAvailabilityRule { weekday: number; start_local: string; end_local: string; kind: 'work' | 'focus' }
/** A day unlike its weekday: `off` (without times, the whole day) or `extra` (with both times). */
export interface PlannerAvailabilityException { date: string; kind: 'off' | 'extra'; start_local: string | null; end_local: string | null }
export interface PlannerAvailabilityPrefs {
  max_daily_focus_min: number;
  break_after_min: number;
  break_min: number;
  day_start_local: string;
  day_end_local: string;
  /** Which estimate a plan reserves time for. */
  risk_level: 'p50' | 'p90';
}
/**
 * The owner's available hours. `version` is the availability version: it moves
 * when the hours or an appointment change. Without any rule there are no free
 * slots to plan in.
 */
export interface PlannerAvailability {
  version: number;
  /** IANA zone the hours are read in. */
  time_zone: string;
  /** Ordered by weekday, then start. */
  rules: PlannerAvailabilityRule[];
  /** Ordered by date. */
  exceptions: PlannerAvailabilityException[];
  prefs: PlannerAvailabilityPrefs;
}
/** planner_put_availability argument `availability`: everything but the version. */
export type PlannerAvailabilityPut = Omit<PlannerAvailability, 'version'>;

// ---- Planner intake (the manual 계획 세우기, PHASE2-PLAN §2.8) ----
// planner_start_intake opens a session with what is known (nothing is made
// before it); planner_answer_intake takes up to two rounds of answers, after
// which the session is in `decomposition` with a draft (prep → work → review);
// planner_update_draft edits it and planner_approve_draft turns its steps into
// tasks of the session's goal. planner_cancel_intake closes a session without
// approving it (its goal stays, without tasks). Each write takes the session
// `version` last read as `expectedVersion`; a draft's `version` is its
// session's. planner_get_intake, planner_get_draft and planner_list_goals read.
// Issue paths are JSON pointers: `/input/<field>`, `/goal_id`, `/answers`
// and `/answers/<i>/<part>`, `/steps` (a rule over the whole draft),
// `/steps/<i>/<part>`, a step key such as `s2` (a rule over that step),
// `/assumptions/<i>`, `/questions_remaining`.

/** An interview field, named by its PlannerIntakeInput key in questions, answers and assumptions too. */
export type PlannerIntakeField =
  | 'deliverable' | 'due_at' | 'estimated_scope' | 'current_progress' | 'availability_confirmed'
  | 'prerequisites' | 'priority' | 'max_focus_minutes' | 'review_needed';
export type PlannerIntakeState =
  | 'created' | 'type_detection' | 'clarification' | 'needs_input' | 'decomposition' | 'feasibility_check'
  | 'plan_proposals' | 'awaiting_approval' | 'scheduled' | 'cancelled' | 'failed';
export type PlannerAnswerAction = 'answer' | 'skip' | 'idk';
/** A value an answer or `prerequisites` holds: text (≤2,000), a number, a boolean, up to 20 lines of ≤200 characters, or null. */
export type PlannerIntakeValue = string | number | boolean | string[] | null;
/**
 * What the user says about the work; only `title` (≤200) is required. A due is
 * `due_at` (an RFC 3339 instant) or `due_date` (a whole day in the owner's
 * zone), not both; approval gives it to every task.
 */
export interface PlannerIntakeInput {
  title: string;
  /** ≤4,000. */
  description?: string | null;
  /** ≤2,000. */
  deliverable?: string | null;
  due_at?: string | null;
  due_date?: string | null;
  estimated_scope?: 'small' | 'medium' | 'large' | null;
  /** A fraction from 0 to 1, or the user's words (≤100). */
  current_progress?: number | string | null;
  availability_confirmed?: boolean | null;
  prerequisites?: PlannerIntakeValue;
  /** 1 (highest) to 4; the approved tasks' priority (3 when absent). */
  priority?: number | null;
  /** 5–1,440: the longest session of an approved task. */
  max_focus_minutes?: number | null;
  review_needed?: boolean | null;
}
/** The input as a session shows it: every field, null when unknown; `due_at` in UTC. */
export type PlannerIntakeInputView = Required<PlannerIntakeInput>;
/** planner_start_intake argument `intake`. Without `goal_id` a goal named after the title is made; `origin` goes onto every approved task. */
export interface PlannerIntakeStart {
  input: PlannerIntakeInput;
  goal_id?: string;
  origin?: PlannerTaskOrigin;
}
/** A question of this round; `prompt` is Korean. */
export interface PlannerIntakeQuestion {
  field: PlannerIntakeField;
  prompt: string;
  required: boolean;
  choices: PlannerAnswerAction[];
}
/** What the plan assumes for a field skipped, not known or left unanswered; `value` is Korean. */
export interface PlannerIntakeAssumption {
  field: PlannerIntakeField;
  reason: 'skip' | 'idk' | 'unanswered';
  value: string;
}
/** planner_answer_intake `answers` item (1–5 a call): `answer` needs a `value` (null counts), `skip` and `idk` take none. */
export type PlannerIntakeAnswer =
  | { question_key: PlannerIntakeField; action: 'answer'; value: PlannerIntakeValue }
  | { question_key: PlannerIntakeField; action: 'skip' | 'idk' };
/** An answer as the session lists it; `value` is null for `skip` and `idk`. */
export interface PlannerIntakeAnswerRecord {
  question_key: PlannerIntakeField;
  action: PlannerAnswerAction;
  value: PlannerIntakeValue;
  /** The question as it was shown. */
  question_text: string;
  skipped: boolean;
}
/** Minutes: P50 5–2,400 (a step above 240 must be split), P90 5–4,800 and not below P50. */
export interface PlannerStepEstimate { p50_minutes: number; p90_minutes: number }
/** One step of a draft; approval makes it a task. */
export interface PlannerDraftStep {
  /** `s` and one or two digits, unique in the draft. */
  key: string;
  /** ≤120, not blank. */
  title: string;
  /** ≤300. */
  deliverable: string;
  /** ≤300. */
  done_criteria: string;
  kind: 'prep' | 'work' | 'review' | 'buffer';
  estimate: PlannerStepEstimate;
  /** Keys of the steps that come first; unknown keys are dropped. */
  depends_on: string[];
  splittable: boolean;
}
/**
 * One planning decision a note supports, as an AI draft grounded on the goal's
 * notes cites it; evidence citing anything the call did not send was removed.
 */
export interface PlannerDraftEvidence {
  /** `fact`: the note says it; `inference`: drawn from it. */
  kind: 'fact' | 'inference';
  /** ≤200, links replaced by "[link removed]". */
  statement: string;
  /** The note cited (planner_get_note). */
  note_id: string;
  /** The cited section's hash: 16 lower-case hex digits. */
  section_hash: string;
  /** The cited section's number in the note as it was sent, from 0 (paragraphs, and headings without one); null for a draft written before it was recorded. */
  section_index: number | null;
  /** The nearest heading above that section as it was sent (redacted, ≤100); null under no heading or when unknown. */
  section_heading: string | null;
  /** The draft steps it supports, possibly none; an edit keeps the keys of the steps that remain. */
  step_keys: string[];
  /** When the note last changed before it was sent; a later change may make the evidence stale. */
  note_updated_at: string;
}
/** 3–12 steps with at least one `review` or `buffer` and no dependency loop to approve. */
export interface PlannerDraft {
  steps: PlannerDraftStep[];
  /** Lines of what the plan assumes (each ≤200). */
  assumptions: string[];
  /** ≤5, each ≤300. */
  questions_remaining: string[];
  /**
   * The evidence of an AI draft grounded on notes; null for any other draft.
   * Always sent; optional so a draft the screen rebuilds may leave it out.
   */
  evidence?: PlannerDraftEvidence[] | null;
}
/** planner_get_draft and planner_update_draft: the draft and its session's version. */
export interface PlannerIntakeDraft extends PlannerDraft { version: number }
/** planner_update_draft argument `patch`: each part present replaces the draft's. */
export interface PlannerDraftPatch {
  steps?: PlannerDraftStep[];
  assumptions?: string[];
  questions_remaining?: string[];
}
/**
 * Why an AI step of a session did not run or finish: `llm_unavailable` (the AI
 * 도우미 could not be used when it started, so it is manual: not an error to
 * show), `ai_interrupted` (a restart, backup, restore or update cut the call
 * off: planner_resume_intake runs it again) or `ai_cancelled` (직접 쓰기 stopped it).
 */
export type PlannerIntakeErrorCode = 'llm_unavailable' | 'ai_interrupted' | 'ai_cancelled';
/**
 * A 계획 세우기 session. `questions` and `assumptions` are the round's, only in
 * `clarification` (a session whose input knew every field has no question and
 * moves on when one known field is sent again as an answer); `draft` is there
 * from `decomposition` on. A session is `manual` when its draft is written
 * without AI: the AI 도우미 could not be used when it started (`error.code`
 * `llm_unavailable`), the person chose 직접 쓰기 (`ai_cancelled` if that stopped a
 * call), or the AI call failed (no error).
 */
export interface PlannerIntakeSession {
  id: string;
  /** The goal its approval plans for. */
  goal_id: string;
  state: PlannerIntakeState;
  input: PlannerIntakeInputView;
  origin: PlannerTaskOrigin | null;
  /** A `similar` type names the template it proposes; the session then waits in `type_detection` for planner_confirm_intake_type. */
  detected_type: { classification: 'new' | 'similar'; template_id: string | null; confidence: number; missing_required: PlannerIntakeField[] } | null;
  /** The template the person confirmed as similar. */
  template_id: string | null;
  /** 1 or 2. */
  round: number;
  manual: boolean;
  error: { code: PlannerIntakeErrorCode } | null;
  /**
   * The "AI 대기" shape: an AI decomposition without its draft or an error. The
   * command that started the call still waits for it; a screen that lost that
   * command reads the session again every few seconds.
   */
  ai_waiting: boolean;
  questions: PlannerIntakeQuestion[];
  assumptions: PlannerIntakeAssumption[];
  answers: PlannerIntakeAnswerRecord[];
  draft: PlannerDraft | null;
  version: number;
  created_at: string;
  updated_at: string;
}
// ---- 계획 세우기 with the AI 도우미 (PHASE3-PLAN B15, SERVER-SPEC §3.6, §7.10) ----
// planner_start_intake makes an AI session (not `manual`, no error) when the AI
// 도우미 can be used, else a manual one; it sends nothing. planner_answer_intake
// (the answers that end the interview), planner_confirm_intake_type
// (`id`, `confirmation`, `expectedVersion`) and planner_resume_intake (`id`,
// `expectedVersion`: a paused interview, or 다시 시도 of `ai_interrupted`) wait
// while the AI 도우미 writes the draft of an AI session (about 250 s at most)
// and resolve with the session: its draft (the AI's, or the manual one when
// the call failed or the AI 도우미 went off), or `ai_interrupted`. Meanwhile
// planner_get_intake shows `ai_waiting` and every other command works.
// planner_manual_intake (직접 쓰기, `id`, `expectedVersion`) and
// planner_cancel_intake stop the call and wait up to 5 s; the waiting command
// then resolves with the session as the stopped call left it (still
// `ai_waiting`), so the screen keeps the 직접 쓰기 or 취소 result instead.
// planner_pause_intake (`id`, `expectedVersion`) moves `clarification` to
// `needs_input`. Rejections: `forbidden` while the planner extension is off;
// `validation_failed` at `id`, `expected_version` or `/template_id`;
// `not_found` for an unknown session or template; `version_conflict`;
// `illegal_transition`; `budget_exceeded` when the AI budget is used up (the
// session already has its manual draft: read it again).
/** planner_confirm_intake_type argument `confirmation`. */
export type PlannerTypeConfirmation = { similar: true; template_id: string } | { similar: false };
/** How a template's estimates fared, each part when known. */
export interface PlannerTemplateStats { sample_count: number | null; mean_ratio: number | null; p90_ratio: number | null }
/** A template of the catalog: a reusable outline of steps, saved from the approved plan of a goal (DECISIONS D30, below). */
export interface PlannerTemplate {
  id: string;
  /** ≤200. */
  name: string;
  steps: PlannerDraftStep[];
  stats: PlannerTemplateStats;
  source: 'user' | 'system';
  /** 0–1. */
  confidence: number;
  version: number;
  created_at: string;
  updated_at: string;
}
/** planner_list_templates: by name, then id; `next_cursor` is null on the last page. */
export interface PlannerTemplatePage { items: PlannerTemplate[]; next_cursor: string | null }
/** planner_list_templates argument `query`: `query` (≤200) is text the name contains, case folded; 20 a page by default, at most 100. */
export interface PlannerTemplateQuery { query?: string; cursor?: string; limit?: number }
/** planner_approve_draft: the session (now `feasibility_check`) and the Inbox tasks it made, each after the ones it depends on. */
export interface PlannerIntakeApproval { session: PlannerIntakeSession; tasks: PlannerTask[] }
/** A goal and the tasks its approvals made, in step order; ids of tasks deleted since stay. */
export interface PlannerGoal {
  id: string;
  title: string;
  status: 'active' | 'completed' | 'archived';
  /** The exam a 시험 준비 made the goal for (PlannerExamReviews); null for any other goal. */
  exam_commitment_id: string | null;
  created_at: string;
  task_ids: string[];
}
/** planner_list_goals argument `query`; 50 a page by default, at most 100. */
export interface PlannerGoalQuery { cursor?: string; limit?: number }
/** Newest first. */
export interface PlannerGoalPage { items: PlannerGoal[]; next_cursor: string | null }

// ---- Planner plans (PHASE2-PLAN B4b, SERVER-SPEC §3.7) ----
// planner_create_plan makes up to three schedule candidates, one per policy,
// for a goal's tasks or named tasks over a horizon, from the tasks' estimates
// (a 계획 세우기 approval gives them), the hours and the appointments; the
// plan stays a draft until planner_approve_candidate turns a candidate, or an
// edit of it, into the plan's next version of approved blocks.
// planner_regenerate_plan makes the candidates again over the same scope and
// horizon (the old candidates are gone: approving one is `not_found`), and
// planner_preview_candidate checks an edit without writing; both take the
// plan's `version` as `expectedVersion`. planner_approve_candidate takes the
// plan's `availability_version` as `availabilityVersion` and fails with
// `availability_changed` when the hours or an appointment changed since
// (regenerate, then choose again), with `constraint_violation` and its
// `violations` when the blocks break a rule. planner_list_blocks lists
// approved blocks; planner_set_block_lock takes the block's `version`.
// Explanations and violations are codes with parameters for the screen to
// word; a parameter is a number or an opaque token (an id, an instant, a date,
// a code), never user text. Reads, the preview included, work while the
// extension is off. Issue paths: `/scope`, `/scope/goal_id`,
// `/scope/task_ids` and `/scope/task_ids/<i>`, `/scope/<task id>` (a task
// without an estimate, or gone), `/policies` and `/policies/<i>`,
// `/horizon/start`, `/horizon/end`, `/horizon`, `/commitments`, `/blocks`,
// `/blocks/<i>` and `/blocks/<i>/task_id` (the same under `/edited_blocks`),
// `/from`, `/to`, `/limit`, `/cursor`, `plan_id`, `candidate_id`, `id`.

export type PlannerPolicy = 'front_loaded' | 'balanced' | 'focus_blocked';
/** What a plan schedules: a goal's tasks or 1–100 named tasks (their dependencies join), exactly one of the two. */
export type PlannerPlanScope = { goal_id: string } | { task_ids: string[] };
/** `[start, end)`: RFC 3339 instants in whole minutes, at most 366 days apart. */
export interface PlannerHorizon { start: string; end: string }
/** planner_create_plan argument `plan`. Without `policies`, all three in the order front_loaded, balanced, focus_blocked. */
export interface PlannerPlanCreate { scope: PlannerPlanScope; horizon: PlannerHorizon; policies?: PlannerPolicy[] }
/** A block of work in a candidate, or in an edit of one: a task of the plan, inside its horizon, in whole minutes. */
export interface PlannerPlanBlock { task_id: string; start_at: string; end_at: string }
export type PlannerCodeParams = Record<string, number | string>;
/**
 * An explanation line (`policy_summary` {policy, policyVersion}, `placement_summary`
 * {blockCount, placedMin, requiredMin, retainedCount}, `constraints_satisfied`,
 * `infeasible_summary` {violationCount}, `h7_deficit` {shortMin, taskId},
 * `unplaced_minutes` {deficitMin}, `capacity_deficit` {capacityDeficitMin},
 * `heuristic_*`, …) or a diversity-note sentence (`diversity_dropped`
 * {dropped, kept, total}, `diversity_distinct` {total}).
 */
export interface PlannerCodedItem { code: string; params: PlannerCodeParams }
/** The scheduler's measures, unrounded: `min_slack_min` is signed and may have a fraction. */
export interface PlannerPlanMetrics {
  total_focus_min: number;
  min_slack_min: number;
  max_daily_load_min: number;
  avg_daily_load_min: number;
  context_switches: number;
  changed_blocks: number;
  deficit_min: number;
  capacity_deficit_min: number;
  p90_coverage_ratio: number;
}
export interface PlannerPlanCandidate {
  id: string;
  policy: PlannerPolicy;
  /** Movable blocks only, by start: locked and past blocks are not repeated. */
  blocks: PlannerPlanBlock[];
  metrics: PlannerPlanMetrics;
  /** True when the validator found nothing wrong. */
  feasible: boolean;
  /** Minutes this candidate could not place. */
  deficit_min: number;
  /** Minutes no schedule could place in the hours, found before generating. */
  capacity_deficit_min: number;
  explanation_items: PlannerCodedItem[];
  /** Why candidates look alike or were dropped; only on the first candidate. */
  diversity_note_items: PlannerCodedItem[];
  generator_version: string;
  input_hash: string;
}
export interface PlannerPlan {
  id: string;
  scope: PlannerPlanScope;
  /** `draft` until a candidate is approved, then `active`. */
  status: 'draft' | 'active' | 'superseded';
  /** The approved version in force; null before the first approval. */
  current_version_id: string | null;
  /** The hours' version the candidates were made for: planner_approve_candidate's `availabilityVersion`. */
  availability_version: number;
  horizon: PlannerHorizon;
  time_zone: string;
  /** In order; at most three, the scheduler drops look-alikes. */
  candidates: PlannerPlanCandidate[];
  /** Moves with a regeneration, an approval and a block lock. */
  version: number;
  created_at: string;
  updated_at: string;
}
/** A broken schedule rule: `code` H1–H8, `message_code` such as `h1_tasks_overlap`, `h2_outside_availability`, `h6_daily_focus_exceeded`, `h7_deficit`. */
export interface PlannerViolation { code: string; task_id: string | null; message_code: string; params: PlannerCodeParams }
/** planner_preview_candidate (`planId`, `candidateId`, `blocks`, `expectedVersion`): what the validator says of the edit. */
export interface PlannerEditPreview {
  feasible: boolean;
  violations: PlannerViolation[];
  /** The candidate's own shortfall; an edit does not recompute it. */
  deficit_min: number;
}
export type PlannerBlockStatus = 'planned' | 'done' | 'skipped' | 'moved' | 'superseded';
/** An approved block. A locked one is never moved by a regeneration or an approval. */
export interface PlannerBlock {
  id: string;
  plan_version_id: string;
  task_id: string;
  start_at: string;
  end_at: string;
  locked: boolean;
  status: PlannerBlockStatus;
  version: number;
}
/** planner_approve_candidate (`planId`, `candidateId`, optional `editedBlocks`, `availabilityVersion`): the plan's new version and the blocks it wrote, by start. */
export interface PlannerPlanVersion {
  id: string;
  plan_id: string;
  /** 1 for a plan's first approval, then one more each time. */
  seq: number;
  candidate_id: string | null;
  created_by: 'user' | 'replan';
  availability_version: number;
  version: number;
  created_at: string;
  blocks: PlannerBlock[];
}
/** planner_list_blocks argument `query`: blocks in force overlapping `[from, to)` (at most 366 days), of every live plan; 100 a page by default, at most 500. */
export interface PlannerBlockQuery { from: string; to: string; cursor?: string; limit?: number }
/** By start, then id. */
export interface PlannerBlockPage { items: PlannerBlock[]; next_cursor: string | null }

// ---- Planner day and focus (PHASE2-PLAN B5, SERVER-SPEC §3.9–3.10) ----
// planner_today takes an optional `date` (`YYYY-MM-DD`); without it the day is
// today in the zone the day is read in (the plans' when they share one, the
// owner's when they differ, else the hours'), and the answer names the day it
// read. The day spans every plan in force (DECISIONS D33). It is a read and works while the
// extension is off. planner_start_session takes `session` and starts focusing
// now, as this device (`client_id` its name: `desktop`, or its device sync id
// once sync gave it one); one session is active at a time
// (`active_session_exists`). planner_pause_session, planner_resume_session and
// planner_complete_session take `id` and the session's `version` as
// `expectedVersion`; completing a session started from a block marks the block
// `done`. planner_review_session takes `id`, `review` and the version the
// completion returned (a review does not move it); a second review or a
// review before completion is `session_state_conflict`. planner_active_session
// is the fork's: the session the focus row shows (the active one, else the
// paused one changed last, else null). The app pauses the active session it
// started when it quits normally, so after a restart that session comes back
// paused; another device's session (device sync) is left to that device. Issue paths: `/date`, `/task_id`, `/block_id`, `/outcome`,
// `/reason_chips` and `/reason_chips/<i>`, `/note`, `id`, `expected_version`.

/** A plan in force and its own version (not a plan_version_id): what a proposal of its blocks takes as `expectedVersion`. */
export interface PlannerTodayPlan { id: string; version: number }
/** A block of the day, its task's title (null once the task was deleted) and the plan it belongs to. */
export interface PlannerTodayBlock extends PlannerBlock { title: string | null; plan: PlannerTodayPlan }
/** Why the day is at risk: an overdue task, the smallest slack below zero (minutes, negative), or the minutes still planned for the day past the daily focus limit. */
export type PlannerRiskReason =
  | { code: 'task_overdue'; task_id: string; title: string | null }
  | { code: 'negative_slack'; minutes: number }
  | { code: 'daily_focus_cap_exceeded'; minutes: number };
export interface PlannerTodayRisk {
  /** `high`: a task is overdue or the slack is below zero; `medium`: the day still holds more than the daily focus limit. */
  level: 'low' | 'medium' | 'high';
  /** At most 20: the overdue tasks, then the slack, then the limit. */
  reasons: PlannerRiskReason[];
}
/** planner_today: the day of every plan in force. Without one: no blocks, slack 0, `low`, no plans. */
export interface PlannerToday {
  date: string;
  /** The zone `date` and the blocks' days are read in: the plans' when they share one, the owner's when they differ, else the hours'. */
  time_zone: string;
  /** The first three blocks of the day that are not over (planned and not ended, or under a focus session), by start whatever their plan (DECISIONS D36). */
  blocks: PlannerTodayBlock[];
  /** The day's blocks finished (`done`), whatever their time. */
  done_count: number;
  /** The day's blocks not over beyond those in `blocks`. */
  more_count: number;
  /** Whole minutes over the open tasks of the plans due within seven days: from each one's last block (or now) to its due. Negative means a due is at risk; 0 when none counts. */
  slack_min: number;
  risk: PlannerTodayRisk;
  /** Every plan in force with its version, by id. */
  plans: PlannerTodayPlan[];
}
/** planner_start_session argument `session`: a live task, and optionally one of its approved blocks. */
export interface PlannerSessionStart { task_id: string; block_id?: string }
export type PlannerSessionState = 'active' | 'paused' | 'completed' | 'abandoned';
/**
 * A focus session. Times are the backend's; the seconds count up to the
 * session's last event, so while it is `active` the focus so far is
 * `focused_sec` + (now − (`started_at` + `focused_sec` + `paused_sec` seconds)).
 * Every window hears planner://session-changed with the session once a start, pause, resume, completion or
 * the pause at quitting has committed (not after a review, which leaves the session as it was).
 */
export interface PlannerWorkSession {
  id: string;
  task_id: string;
  /** Null once the task was deleted. */
  task_title: string | null;
  block_id: string | null;
  state: PlannerSessionState;
  started_at: string;
  /** Set when the session is completed. */
  ended_at: string | null;
  focused_sec: number;
  paused_sec: number;
  /** The device that started it: `desktop`, or a device sync id once sync gave the device one. */
  client_id: string;
  /** This device started it (its `client_id` is this device's); false for one that came from another device through device sync. */
  this_device: boolean;
  version: number;
  created_at: string;
  updated_at: string;
}
export type PlannerReviewOutcome = 'done' | 'partial' | 'blocked';
export type PlannerReasonChip = 'focus_lost' | 'interrupted' | 'task_larger' | 'task_smaller' | 'blocked_dependency' | 'low_energy' | 'other';
/** planner_review_session argument `review`: up to ten distinct chips; the note (at most 2,000 characters) is private and never logged. */
export interface PlannerSessionReview { outcome: PlannerReviewOutcome; reason_chips?: PlannerReasonChip[]; note?: string | null }
/** planner_review_session: the learning sample the review left. */
export interface PlannerEstimationFeedback {
  task_id: string;
  /** The task's latest base estimate in minutes (the approval's or the user's own); 0 without one. */
  estimated_p50: number;
  /** The focus of all the task's completed sessions, in whole minutes. */
  actual_focus_min: number;
  /** After learning recomputed: `outlier` when either number is 0 or the sample is far from the others of its group. */
  quality: 'ok' | 'outlier' | 'excluded';
}

// ---- Planner today proposals (PHASE2-PLAN B7, SERVER-SPEC §6.2) ----
// planner_shrink_today takes `shrink` and planner_reschedule_today takes
// `reschedule`, each with the version of the blocks' plan
// (PlannerTodayBlock.plan.version) as `expectedVersion`. They store a proposal
// and change no block; proposals do not replace each other. The blocks must be
// of one plan in force, not started and not locked; blocks of two plans are
// refused under `/block_ids`. planner_approve_today_proposal takes the
// proposal's `id` and its `availability_version` as `availabilityVersion` and
// writes the plan's next version: every unlocked block from now on is written
// again (locked ones stay the same rows), so read the day again afterwards.
// Refusals: `not_found` without a plan in force or for a proposal that is
// gone; `version_conflict` when the plan's version moved (a lock, an approval);
// `availability_changed` when the hours or an appointment changed since;
// `illegal_transition` once approved, a day after it was made (`expires_at`),
// when another version became current or the plan is no longer in force, or a
// task was finished or deleted since; `constraint_violation` with `violations` when the change
// breaks a schedule rule (H5 too short a session, H6 a missing break, H3 a
// step before the one it waits for). In every case read the day again and
// propose anew. Issue paths: `/date`, `/block_id`, `/block_ids` and
// `/block_ids/<i>`, `/target_min`, `/to_date`, `id`, `expected_version`.

/** planner_shrink_today argument `shrink`: `target_min` (1 to the block's current length) from the same start. `date` is the day shown, recorded only. */
export interface PlannerTodayShrink { date: string; block_id: string; target_min: number }
/** planner_reschedule_today argument `reschedule`: 1–50 blocks, each to the first later free time on the five-minute grid, keeping its length; `to_date` (inside the plan's horizon) is where the search starts, not a limit. */
export interface PlannerTodayReschedule { date: string; block_ids: string[]; to_date?: string }
/** A changed block of a proposal: the block it replaces and its new times. */
export interface PlannerProposedBlock {
  block_id: string;
  task_id: string;
  /** Null once the task was deleted. */
  title: string | null;
  start_at: string;
  end_at: string;
}
/** planner_shrink_today and planner_reschedule_today: a pending proposal. Approval returns a PlannerPlanVersion. */
export interface PlannerTodayProposal {
  id: string;
  /** The plan whose blocks it changes. */
  plan_id: string;
  kind: 'shrink' | 'reschedule';
  date: string;
  time_zone: string;
  /** The plan version the proposal was made from. */
  base_plan_version_id: string;
  /** What planner_approve_today_proposal takes as `availabilityVersion`. */
  availability_version: number;
  /** The changed blocks in their original start order. */
  blocks: PlannerProposedBlock[];
  /** A day after it was made; approving later is `illegal_transition`. */
  expires_at: string;
  /** Always 1. */
  version: number;
  created_at: string;
}

// ---- Planner replanning (PHASE3-PLAN B12, SERVER-SPEC §3.13, §6.7) ----
// 다시 맞추기. planner_request_replan_proposal takes `request`;
// planner_list_replan_proposals an optional `query`; planner_get_replan_proposal
// `id`; planner_approve_replan_proposal `id`, an optional `editedBlocks`
// (PlannerPlanBlock[], instead of the candidate's) and the proposal's
// `availability_version` as `availabilityVersion`;
// planner_reject_replan_proposal `id`, an optional `reason` (the person's
// own text, at most 500 characters, stored and never returned) and the
// proposal's `version` as `expectedVersion`. A proposal changes no block.
// Its approval returns a PlannerPlanVersion made by `replan` and writes the
// plan's future unlocked blocks again as new rows (locked ones stay), so read
// the day again. Listing and reading expire stale proposals first and work
// while the extension is off. Rejections: `replan_suppressed` with
// `retry_after_sec` (the reason was rejected for this plan less than a day
// ago, or two proposals of any plan were already made today in the hours'
// zone);
// `proposal_state_conflict` (no longer pending, past its expiry, the plan's
// version changed or a task of it was finished or deleted since, or the plan
// has no approved schedule); `availability_changed` (the hours or an
// appointment changed since); `constraint_violation` with `violations` when it
// no longer fits what is in force; `not_found`; `validation_failed` at
// `/plan_id`, `/reason`, `/affected_task_ids`, `/affected_task_ids/<i>`,
// `/state`, `/limit`, `/cursor` or `/edited_blocks…`.

/** Why a proposal was made: with the plan, what a rejection's hold and the one pending proposal per plan and reason go by. */
export type PlannerReplanReason =
  | 'deadline_slack_negative' | 'commitment_overlap' | 'early_completion_capacity' | 'dependency_change'
  | 'user_request';
/** Detection makes the first three; a request is always `user_request`. */
export type PlannerReplanTriggerKind = 'deadline_risk' | 'commitment_conflict' | 'early_completion' | 'user_request';
export type PlannerReplanState = 'pending' | 'approved' | 'rejected' | 'expired' | 'superseded';
/** Information only: none of them stops an approval. */
export type PlannerReplanFlag = 'infeasible' | 'bound_exceeded' | 'scope_extended' | 'capacity_deficit';
/** planner_request_replan_proposal argument `request`. Without `reason`, `user_request`; without `affected_task_ids` (1–500 open tasks of the plan), every open task of it. */
export interface PlannerReplanRequest { plan_id: string; reason?: PlannerReplanReason; affected_task_ids?: string[] }
/** planner_list_replan_proposals argument `query`: newest first, of one state or any; `limit` 1–100 (20 by default). */
export interface PlannerReplanQuery { state?: PlannerReplanState; cursor?: string; limit?: number }
export interface PlannerReplanTrigger {
  kind: PlannerReplanTriggerKind;
  reason: PlannerReplanReason;
  detected_at: string;
  /** The tasks it may move, in id order. */
  affected_task_ids: string[];
}
/** A block the candidate places; `title` is null once the task was deleted. */
export interface PlannerReplanBlock { task_id: string; title: string | null; start_at: string; end_at: string }
/** The plan's future unlocked blocks as the scheduler would place them now; locked blocks are kept and not repeated. */
export interface PlannerReplanCandidate {
  blocks: PlannerReplanBlock[];
  metrics: PlannerPlanMetrics;
  /** Blocks it changes, against `bound` (2 × the affected future blocks + 2). */
  changed_blocks: number;
  bound: number;
  flags: PlannerReplanFlag[];
  explanation_items: PlannerCodedItem[];
}
/** A block of the plan as it stood when the proposal was made: replaced by an approval, or kept when locked. */
export interface PlannerReplanBeforeBlock {
  id: string;
  plan_version_id: string;
  task_id: string;
  title: string | null;
  start_at: string;
  end_at: string;
  locked: boolean;
  status: PlannerBlockStatus;
  version: number;
}
/** Minutes a task had to spare before its due, signed, may have a fraction. */
export interface PlannerReplanTaskSlack { task_id: string; title: string | null; due_at: string; slack_min: number }
/** Every block of the plan from then on that was neither done nor superseded, by start, with its measures. */
export interface PlannerReplanBefore {
  captured_at: string;
  blocks: PlannerReplanBeforeBlock[];
  metrics: { total_focus_min: number; min_slack_min: number; task_slack: PlannerReplanTaskSlack[] };
}
export interface PlannerReplanProposal {
  id: string;
  /** The plan whose future blocks it reschedules. */
  plan_id: string;
  state: PlannerReplanState;
  trigger: PlannerReplanTrigger;
  /** The plan version and the plan's own version it was made from. */
  base_plan_version_id: string;
  base_plan_version: number;
  /** What planner_approve_replan_proposal takes as `availabilityVersion`. */
  availability_version: number;
  candidate: PlannerReplanCandidate;
  /** Null when the stored snapshot does not hold together: then show no difference rather than guess one. */
  before: PlannerReplanBefore | null;
  /** A day after it was made. */
  expires_at: string;
  /** What planner_reject_replan_proposal takes as `expectedVersion`. */
  version: number;
  created_at: string;
}
/** Newest first. */
export interface PlannerReplanProposalPage { items: PlannerReplanProposal[]; next_cursor: string | null }

// ---- Planner folders and appointments (PHASE3-PLAN B8, SERVER-SPEC §3.4, §3.8) ----
// planner_list_projects (optional `query`) lists every folder, archived ones
// included, oldest first: the Inbox (`kind` `inbox`, where a task without a
// folder goes) leads the first page. planner_create_project takes `project`;
// planner_update_project takes `id`, `patch` and the folder's `version` as
// `expectedVersion`. The Inbox can be renamed but never archived
// (`validation_failed` under `archived`); an archived folder is renamed only
// by the patch that brings it back (under `title`); archiving moves and
// deletes no task; a patch without fields changes nothing, the version
// included. There is no delete.
// planner_list_commitments takes `query` (a window of whole minutes, at most
// 366 days, 2,000 occurrences a page at most) and works while the extension
// is off. planner_create_commitment takes `commitment`;
// planner_update_commitment (`id`, `patch`, `expectedVersion`) changes every
// occurrence; planner_delete_commitment (`id`, `expectedVersion`) soft-deletes.
// Each write moves the hours' version (PlannerAvailability.version), so read
// it again before planner_put_availability. An appointment from Google
// Calendar (`source` `google`) can be neither changed nor deleted
// (`illegal_transition`) and no write may name that source. Issue paths:
// `title`, `archived` (folders); `/title`, `/start_at`, `/end_at`, `/time_zone`,
// `/rrule`, `/source` (appointments); `/from`, `/to` (and `/rrule` for a
// window that runs backwards), `cursor`, `limit`, `id`, `expected_version`.

export type PlannerProjectKind = 'inbox' | 'normal';
export interface PlannerProject {
  id: string;
  title: string;
  kind: PlannerProjectKind;
  archived: boolean;
  version: number;
  created_at: string;
  updated_at: string;
}
/** planner_list_projects argument `query`: 20 a page by default, 1 to 100. */
export interface PlannerProjectQuery { cursor?: string; limit?: number }
export interface PlannerProjectPage { items: PlannerProject[]; next_cursor: string | null }
/** planner_create_project argument `project`: 1 to 200 characters, not blank. */
export interface PlannerProjectCreate { title: string }
/** planner_update_project argument `patch`: `archived: false` brings a folder back. */
export interface PlannerProjectPatch { title?: string; archived?: boolean }

export type PlannerCommitmentSource = 'manual' | 'caldav' | 'vikunja' | 'google';
/**
 * What an appointment is (DECISIONS D38): a `class` always names its term (with
 * a rule it is a row of the term's timetable, see PlannerTimetableRow), an
 * `exam` happens once and may name its term.
 */
export type PlannerCommitmentKind = 'appointment' | 'class' | 'exam';
/**
 * An appointment: its first (or only) occurrence `[start_at, end_at)`, and with
 * `rrule` (the bounded RFC 5545 subset: FREQ DAILY/WEEKLY/MONTHLY/YEARLY,
 * INTERVAL, COUNT up to 1,000, UNTIL, BYDAY with WEEKLY, BYMONTHDAY with
 * MONTHLY, WKST=MO) a repetition on the wall clock of `time_zone`; every
 * occurrence lasts as long as the first.
 */
export interface PlannerCommitment {
  id: string;
  /** 1 to 200 characters, kept as written (a blank one is accepted). */
  title: string;
  start_at: string;
  end_at: string;
  time_zone: string;
  rrule: string | null;
  /** `google`: imported, read-only here. */
  source: PlannerCommitmentSource;
  kind: PlannerCommitmentKind;
  /** The term of a class (always) or an exam; null for an appointment. */
  term_id: string | null;
  /** The Cybercampus course key of a class or an exam (1 to 64 characters, no white space). */
  course_key: string | null;
  /** Where it happens: 1 to 60 characters, not blank, kept as written. */
  location: string | null;
  version: number;
  created_at: string;
  updated_at: string;
}
export interface PlannerOccurrence { start_at: string; end_at: string }
/** A listed appointment with its occurrences in the window; one with a rule is listed even with none there. */
export interface PlannerListedCommitment extends PlannerCommitment { occurrences: PlannerOccurrence[] }
/** planner_list_commitments argument `query`: `[from, to)`, 20 a page by default, 1 to 100. */
export interface PlannerCommitmentQuery { from: string; to: string; cursor?: string; limit?: number }
/** By id; `next_cursor` is set while a page is full. */
export interface PlannerCommitmentPage { items: PlannerListedCommitment[]; next_cursor: string | null }
/**
 * planner_list_block_conflicts (argument `commitmentIds`: at most 500
 * appointment ids, every appointment when absent; a read that works while
 * the planner is off), DECISIONS D47: a plan in force whose blocks that have
 * not started and are not done lie over those appointments, by plan id. It
 * is named by its goal's title (`goal_title`) or the first live task its
 * scope names (`task_title`); `task_ids` are the open tasks of those
 * blocks, a 다시 맞추기 request's `affected_task_ids` (empty when none is).
 */
export interface PlannerBlockConflict {
  plan_id: string;
  plan_version: number;
  scope: PlannerPlanScope;
  goal_title: string | null;
  task_title: string | null;
  block_count: number;
  first_start_at: string;
  task_ids: string[];
}
/**
 * planner_create_commitment argument `commitment`: the start at most ten years
 * back, the end after it; without `source`, `manual`; without `kind`, an
 * appointment (which names no term or course). A class names its term and has
 * no `rrule` here (a make-up class; weekly ones go through
 * planner_put_timetable); an exam has no `rrule`.
 */
export interface PlannerCommitmentCreate {
  title: string;
  start_at: string;
  end_at: string;
  time_zone: string;
  rrule?: string | null;
  source?: Exclude<PlannerCommitmentSource, 'google'>;
  kind?: PlannerCommitmentKind;
  term_id?: string | null;
  course_key?: string | null;
  location?: string | null;
}
/**
 * planner_update_commitment argument `patch`: only the fields present change;
 * `rrule: null` ends the repetition, `null` clears `term_id`, `course_key` or
 * `location`. A timetable class (a class with a rule) keeps its start, end,
 * zone, rule, kind and term here (`validation_failed` under that field); its
 * title, course key and place change.
 */
export interface PlannerCommitmentPatch {
  title?: string;
  start_at?: string;
  end_at?: string;
  time_zone?: string;
  rrule?: string | null;
  source?: Exclude<PlannerCommitmentSource, 'google'>;
  kind?: PlannerCommitmentKind;
  term_id?: string | null;
  course_key?: string | null;
  location?: string | null;
}

// ---- Terms and timetables (PHASE4-PLAN §2.2, B16; DECISIONS D38) ----
// The `semester` extension (학기). planner_list_terms (no argument),
// planner_get_timetable (`termId`), planner_list_term_commitments (`termId`:
// the term's classes and exams, timetable rows, make-up classes and exams, in
// the order they were made; the exam list is the `kind: 'exam'` ones) and
// planner_get_semester_settings work while either extension is off. The writes
// need both `planner` and `semester` (`forbidden`, the planner's message
// first): planner_create_term (`term`), planner_update_term (`id`, `patch`,
// `expectedVersion`), planner_delete_term (`id`, `expectedVersion`; it deletes
// the term's classes and exams too), planner_put_timetable (`termId`, `rows`,
// `expectedVersion` = the term's version) and planner_save_semester_settings
// (`settings`). The appointment commands need only `planner`, so classes and
// exams stay changeable and deletable among the appointments with `semester`
// off. Every accepted timetable is a new term version (use the answer's
// `term.version` next); new term days rewrite every class (read the timetable
// again after planner_update_term). Issue paths: `/title`, `/start_date`,
// `/end_date`, `/rows`, `/rows/<i>/{title,weekdays,start,end,location,
// course_key,id,version}`, `id`, `term_id`, `expected_version`; the
// appointment commands add `/kind`, `/term_id`, `/course_key`, `/location`.
// A missing term is `not_found`; a row naming a class that is not in the
// timetable is `not_found` with its own message; a stale term or class version
// is `version_conflict`.

/** A term (학기): `start_date` to `end_date` (`YYYY-MM-DD`), both included; live terms never overlap. */
export interface PlannerTerm {
  id: string;
  /** 1 to 40 characters, trimmed. */
  title: string;
  start_date: string;
  end_date: string;
  version: number;
  created_at: string;
  updated_at: string;
}
/** planner_create_term argument `term`: 7 to 200 days, within ten years of now, sharing no day with a live term. */
export interface PlannerTermCreate { title: string; start_date: string; end_date: string }
/** planner_update_term argument `patch`: only the fields present change. */
export interface PlannerTermPatch { title?: string; start_date?: string; end_date?: string }
/**
 * A row of a timetable: a class with `rrule` `FREQ=WEEKLY;BYDAY=…;UNTIL=<the
 * term's last day>` whose first occurrence is the first of its weekdays on or
 * after the term's first day, and the weekdays (ISO, 1 Monday to 7 Sunday,
 * ascending) and wall-clock times (`HH:MM`, an end up to `24:00`) in its
 * `time_zone` (the hours' zone when the row was made).
 */
export interface PlannerTimetableRow extends PlannerCommitment {
  weekdays: number[];
  start: string;
  end: string;
}
/** A term with its timetable's rows, in the order they were made. */
export interface PlannerTimetable { term: PlannerTerm; rows: PlannerTimetableRow[] }
/**
 * One row of planner_put_timetable's `rows` (at most 60): with `id` and that
 * class's `version` it changes the class (a row that changes nothing keeps the
 * version), without both it makes one; a class no row names is deleted.
 * `title` 1 to 200 characters, `weekdays` different days 1–7, `start` before
 * `end`; `location` and `course_key` null when there is none.
 */
export interface PlannerTimetableRowInput {
  id?: string;
  version?: number;
  title: string;
  weekdays: number[];
  start: string;
  end: string;
  location?: string | null;
  course_key?: string | null;
}
/** The switches of 설정 › 학기 (defaults: on, on, off). planner_save_semester_settings saves all three. */
export interface PlannerSemesterSettings {
  /** 캘린더에 학기 보기 */
  calendar_view: boolean;
  /** 시험 준비 */
  exam_prep: boolean;
  /**
   * 과부하 주 알림: once a day, from 09:00 in the planner owner's zone, announce the earliest overloaded week of the
   * next four (this one included) not announced yet (off by default; needs the planner, 학기 and 알림·백그라운드
   * extensions and notifications). A click raises planner://overload-alert-clicked with the week's Monday
   * (YYYY-MM-DD); the planner_overload_alert_activation command returns a click that arrived before the window
   * listened.
   */
  overload_alerts: boolean;
}

// ---- 시험 준비 and the 학기 보기 (PHASE4-PLAN §2.4–2.5, B17; DECISIONS D42, D43) ----
// planner_prepare_exam_reviews (`request`) needs `planner`, `semester` and the
// 시험 준비 switch (`forbidden`, the planner's message first, then the term's,
// then the switch's). It writes, for each exam in one transaction, a goal
// naming it and a task per step, then answers with what it made and the `plan`
// to pass to planner_create_plan as its `plan` unchanged (the candidates and
// approval follow as for any plan). An exam that a live goal already prepares
// for is `illegal_transition`: find that goal by `exam_commitment_id` in
// planner_list_goals and plan its tasks with the `{ goal_id }` scope. Issue
// paths: `/exams`, `/exams/<i>/{exam_id,study_minutes,template_id}`,
// `/start_date`; a missing exam or template is `not_found`.
// planner_term_overview (`termId`, optional) works while every extension is
// off: the term named, or else the live term today falls in, or else the 16
// weeks from this one (`term: null`). A bad `termId` is an issue at
// `term_id`, a missing term `not_found`.

/** One exam to prepare for: an exam (kind `exam`) not yet started, 30 to 6,000 minutes of study on the five-minute grid, and the template whose steps to use (none: 개념 정리 40 % → 문제 풀이 40 % → 최종 복습 20 %). */
export interface PlannerExamReviewInput { exam_id: string; study_minutes: number; template_id?: string | null }
/** planner_prepare_exam_reviews argument `request`: 1 to 12 different exams (at most 100 tasks in all) and the first day of study in the hours' zone (none: 14 days before the first exam; a day already past starts now). */
export interface PlannerExamReviewRequest { exams: PlannerExamReviewInput[]; start_date?: string | null }
/** One exam's preparation: the goal `<과목> 시험 준비` (target the exam's day) and its tasks in step order, each due at the exam's start, splittable, waiting for the step before, with its share of the study minutes as a `personal` estimate. */
export interface PlannerExamReview { exam: PlannerCommitment; goal: PlannerGoal; tasks: PlannerTask[] }
/** planner_prepare_exam_reviews: the exams in the request's order, and planner_create_plan's `plan` for every task made over the first day of study (00:00, or now) to the last exam's start. */
export interface PlannerExamReviews {
  reviews: PlannerExamReview[];
  plan: { scope: { task_ids: string[] }; horizon: PlannerHorizon };
}
/**
 * One week of the 학기 보기, Monday to Sunday (`YYYY-MM-DD`) in the owner's zone.
 * Minutes are whole; past weeks have no time and owe nothing (only `done_min`),
 * the current week counts from now. The counts go to the week of the day the
 * calendar shows each item on; an assignment past its deadline but open for late
 * submission, like an overdue task, counts in the current week.
 */
export interface PlannerOverviewWeek {
  /** 1 for the first week: a term's week of its first day (1주차). */
  number: number;
  start: string;
  end: string;
  phase: 'past' | 'current' | 'ahead';
  /** Available hours less appointments (classes and exams too) and finished blocks. */
  open_min: number;
  /** open_min within each day's focus limit: what the load divides by. */
  available_min: number;
  /** Planned blocks in force of open tasks. */
  planned_min: number;
  /** Finished blocks. */
  done_min: number;
  /** Estimates of open tasks due in the week that no block holds. */
  remaining_min: number;
  /** (planned + remaining) ÷ available; null without available time. */
  load: number | null;
  /** tight from 0.85, overloaded above 1.0 (or work in a week without time). */
  level: 'clear' | 'tight' | 'overloaded';
  /** Open tasks due in the week without an estimate. */
  unestimated_count: number;
  exam_count: number;
  /** Open Cybercampus assignments (the calendar's rule). */
  assignment_count: number;
  /** Notice deadlines the calendar shows, by their last day. */
  notice_deadline_count: number;
  /** Academic calendar events overlapping the week. */
  academic_event_count: number;
}
/** planner_term_overview: a term's weeks (week of its first day to week of its last, at most 30) or the 16 weeks from this one. */
export interface PlannerTermOverview {
  term: PlannerTerm | null;
  time_zone: string;
  /** The estimate remaining minutes are read at. */
  risk_level: 'p50' | 'p90';
  weeks: PlannerOverviewWeek[];
  /** Open tasks with an estimate and minutes left but no due: in no week. */
  undated_count: number;
  undated_min: number;
  /** Cybercampus is on and a Cybercampus board subscribed (otherwise assignment_count is 0). */
  assignments_counted: boolean;
  /** 모든 공지의 마감 is on (otherwise only saved notices' deadlines count). */
  all_notice_deadlines: boolean;
  /** 생활 정보 and its 학사 일정 are on (otherwise academic_event_count is 0). */
  academic_events_counted: boolean;
}

// ---- Planner notes (PHASE3-PLAN B9, SERVER-SPEC §3.15, §8) ----
// The contract's context documents, which the screen calls 노트 (Rhythm's
// documents are notices, as in PlannerTask.document_id). planner_list_notes
// takes an optional `query` and works while the extension is off, as do
// planner_get_note (`id`) and planner_list_note_ai_usage (`id`, optional
// `query`). planner_create_note takes `note`; planner_update_note takes `id`,
// `patch` and the note's `version` as `expectedVersion`; planner_delete_note
// (`id`, `expectedVersion`) soft-deletes (the note never goes to 휴지통);
// planner_add_note_link (`id`, `link`, `expectedVersion`) and
// planner_remove_note_link (`id`, `linkId`, `expectedVersion`) move the note's
// version; planner_promote_task_description takes the task's `id` and the
// task's `version` as `expectedVersion` and copies its description, as it is,
// into a new note linked to the task, once while that note lives (again:
// `illegal_transition`); the task does not change. Any change to a note moves
// its version, which makes earlier AI usage of it stale; a patch without
// fields changes nothing. The body is raw Markdown, never rendered here.
// Search (`q`, 1 to 200 characters): NFKC and lower case, split at anything
// not a letter or digit, up to 8 terms that must all match the title or the
// body; terms of one or two characters match anywhere, longer ones through the
// trigram index; title hits rank first. A query of punctuation only finds
// nothing. Issue paths: `/title`, `/body_md`, `/sensitivity`, `/links` and
// `/links/<i>/target_kind`, `/links/<i>/target_id`, `/target_kind`,
// `/target_id` (also a link already there, 50 links, or a filter given half),
// `/q`, `/cursor`, `/description` (a task without a description to
// promote), `id`, `link_id`, `expected_version`.

export type PlannerNoteTargetKind = 'goal' | 'project' | 'task';
/** Nothing acts on it: whether a note may go to an AI call is `llm_allowed` alone. */
export type PlannerNoteSensitivity = 'P1' | 'P2';
/** A live link; `title` is the target's now, null once the goal or task was deleted (the link stays). */
export interface PlannerNoteLink {
  id: string;
  target_kind: PlannerNoteTargetKind;
  target_id: string;
  title: string | null;
  created_at: string;
}
export interface PlannerNote {
  id: string;
  /** 1 to 200 characters, not blank, kept as written. */
  title: string;
  /** Raw Markdown, at most 65,536 characters. */
  body_md: string;
  sensitivity: PlannerNoteSensitivity;
  /** The note's own consent to be sent to an AI call (default false). */
  llm_allowed: boolean;
  /** `task_description`: a promoted task description, whose task is `source_task_id`. */
  source: 'manual' | 'task_description';
  source_task_id: string | null;
  /** Oldest first, at most 50. */
  links: PlannerNoteLink[];
  version: number;
  created_at: string;
  updated_at: string;
}
/** planner_list_notes argument `query`: `target_kind` and `target_id` together or neither; 20 a page by default, a `limit` outside 1 to 100 is cut to it. */
export interface PlannerNoteQuery {
  q?: string;
  target_kind?: PlannerNoteTargetKind;
  target_id?: string;
  cursor?: string;
  limit?: number;
}
/** Without `q` the most recently changed first, with it the best match first. */
export interface PlannerNotePage { items: PlannerNote[]; next_cursor: string | null }
/** planner_add_note_link argument `link`, and each of a new note's `links`. */
export interface PlannerNoteLinkTarget { target_kind: PlannerNoteTargetKind; target_id: string }
/** planner_create_note argument `note`: up to 50 links, each target once. */
export interface PlannerNoteCreate {
  title: string;
  body_md?: string;
  sensitivity?: PlannerNoteSensitivity;
  llm_allowed?: boolean;
  links?: PlannerNoteLinkTarget[];
}
/** planner_update_note argument `patch`: only the fields present change. */
export interface PlannerNotePatch {
  title?: string;
  body_md?: string;
  sensitivity?: PlannerNoteSensitivity;
  llm_allowed?: boolean;
}
/** One AI call a note was sent to, by hashes and size only; `stale` once the note's version moved since. */
export interface PlannerNoteAiUsage {
  id: string;
  agent_run_id: string;
  purpose: string;
  prompt_id_version: string;
  status: 'pending' | 'succeeded' | 'failed' | 'budget_exceeded' | 'cancelled';
  provider: string;
  model: string;
  document_version: number;
  body_hash: string;
  section_hashes: string[];
  sent_bytes: number;
  stale: boolean;
  created_at: string;
}
/** planner_list_note_ai_usage argument `query`: 20 a page by default, a `limit` outside 1 to 100 is cut to it. */
export interface PlannerNoteAiUsageQuery { cursor?: string; limit?: number }
/** Newest first. */
export interface PlannerNoteAiUsagePage { items: PlannerNoteAiUsage[]; next_cursor: string | null }

// ---- Planner estimation (PHASE3-PLAN B11, SERVER-SPEC §3.14, §6.6) ----
// Learning compares each reviewed task's estimated P50 with its actual focus
// and corrects the open tasks of the same template, else the same step kind
// (a task made outside 계획 세우기 learns nothing). Every change recomputes in
// the same transaction, so a task's `estimate` may move after a review, an
// exclusion, a reset or a stated estimate. planner_get_estimation_profile
// takes nothing and works while the extension is off.
// planner_update_estimation_feedback takes `id` (an item's `feedback_id`),
// `patch` and the item's `version` as `expectedVersion`, and returns the item
// at its next version. planner_reset_estimation takes `reset` and returns the
// profile: the forgotten samples leave it and open tasks go back to their
// base. planner_set_task_estimate takes the task's `id`, `estimate` and the
// task's `version` as `expectedVersion` and returns the task, whose version
// stays: the numbers become the task's new base (`personal`, confidence 0.5),
// to which learning applies the task's correction; stating the base again
// changes nothing. Rejections: `not_found` for a sample forgotten by a reset
// or a task deleted, `version_conflict`, `forbidden` while the extension is
// off. Issue paths: `/p50_minutes`, `/p90_minutes`, `/scope`, `/template_id`
// (missing for a template reset, or no such template), `id`,
// `expected_version`.

export type PlannerEstimateMethod = 'personal' | 'template' | 'llm' | 'prior';
/** Minutes on the five-minute grid: P50 as likely shorter as longer, P90 rarely longer. */
export interface PlannerEstimateValue {
  p50_minutes: number;
  p90_minutes: number;
  /** `personal`: the user's own, or a base learning corrected. */
  method: PlannerEstimateMethod;
  /** 0 to 1. */
  confidence: number;
}
/**
 * A task's current estimate, which plans and Today read, and its `base`: the
 * approval's or the user's own, which learning corrects. Equal unless learning
 * corrected it; a form changing the estimate starts from `base`, since stating
 * the corrected numbers would apply the correction twice.
 */
export interface PlannerTaskEstimate extends PlannerEstimateValue { base: PlannerEstimateValue }
/** planner_set_task_estimate argument `estimate`: P50 1 to 100,000 minutes; P90 from P50 to 100,000, or left out for the usual spread. */
export interface PlannerTaskEstimateInput { p50_minutes: number; p90_minutes?: number }
export type PlannerStepKind = 'prep' | 'work' | 'review' | 'buffer';
/** A group of samples: one template's tasks (`key` template:<id>) or one step kind's (`key` kind:<kind>). */
export interface PlannerEstimationGroup {
  dimension: 'template' | 'kind';
  key: string;
  template_id: string | null;
  task_kind: PlannerStepKind | null;
  /** Ratios are actual focus over estimated P50; `p50_ratio` and `p90_ratio` are what learning applies, shrunk toward 1. */
  stats: { sample_count: number; log_ratio_mean: number; log_ratio_std_dev: number; p50_ratio: number; p90_ratio: number };
  sample_count: number;
  /** n / (n + shrinkage_k). */
  confidence: number;
}
/** One sample a review left; only the newest of each task that is not excluded counts. */
export interface PlannerEstimationItem {
  feedback_id: string;
  task_id: string;
  /** Null once the task was deleted. */
  task_title: string | null;
  template_id: string | null;
  task_kind: PlannerStepKind | null;
  estimated_p50: number;
  actual_focus_min: number;
  /** Actual over estimated; 0 when either is 0. */
  ratio: number;
  z_score: number;
  /** `outlier`: either number is 0, or |z_score| is over outlier_z_threshold within its group. */
  quality: 'ok' | 'outlier';
  excluded: boolean;
  created_at: string;
  version: number;
}
/** 내 패턴. Words come from the numbers: no method text is sent. */
export interface PlannerEstimationProfile {
  generated_at: string;
  /** Samples that count. */
  sample_count: number;
  /** n / (n + shrinkage_k); 0 without samples. */
  confidence: number;
  shrinkage_k: number;
  outlier_z_threshold: number;
  /** Groups with samples, by key, at most 200. */
  groups: PlannerEstimationGroup[];
  /** Newest first, at most 2,000. */
  items: PlannerEstimationItem[];
}
/** planner_update_estimation_feedback argument `patch`: true leaves the sample out of learning, false takes it back. */
export interface PlannerEstimationFeedbackPatch { excluded: boolean }
/** planner_reset_estimation argument `reset`. */
export type PlannerEstimationReset = { scope: 'all' } | { scope: 'template'; template_id: string };

// ---- Templates saved from goals (DECISIONS D30) ----
// planner_save_template (`template`) saves the approved plan of a goal as a
// PlannerTemplate: one step per live task of the goal in its order, with the
// task's title, step kind, the goal's tasks it waits for, splitting and base
// estimate. The next 계획 세우기 with a title like the name is `similar` and
// proposes it; confirming it drafts these steps. planner_rename_template
// (`id`, `name`, `expectedVersion`) answers the template at its next
// version; planner_delete_template (`id`, `expectedVersion`) answers nothing
// and keeps the tasks planned with it and their learning. Learning moves a
// template's version when it writes its statistics. Rejections: `forbidden`
// while the planner extension is off; `validation_failed` at `/name` (1–200
// once trimmed), `/goal_id` (malformed, or a goal without tasks), `id`,
// `expected_version`, or `/steps` and a step key when the goal's tasks could
// not be approved as a plan (3–12 of them, a review or buffer one, none over
// 240 minutes), the first such reason being the message; `not_found` for an
// unknown goal or template; `version_conflict`.
/** planner_save_template argument `template`: the name is the goal's title when left out. */
export interface PlannerTemplateSave { goal_id: string; name?: string }

// AI 도우미 (the assistant extension, PHASE3-PLAN §2.2). assistant_status
// returns AssistantStatus; assistant_save_settings (`settings`),
// assistant_save_key (`key`, never returned or read back),
// assistant_forget_key (allowed while the extension is off),
// assistant_set_consent (`granted`, `host`: the host the dialog showed;
// another host than the saved address's is `illegal_transition`),
// assistant_save_budget (`budget`) and assistant_save_notice_requirements
// (`enabled`: 공지에서 요건 읽기, on by default; off stops the notice reads in
// flight) return it too; assistant_spend returns AssistantSpend. Changes are `forbidden` while the extension is off.
// Rejections have the planner commands' shape ({ code, message, issues }) with
// issue paths `base_url`, `model`, `reasoning_effort`, `input_usd_per_m`,
// `output_usd_per_m`, `cached_input_usd_per_m`, `key`, `daily_usd` and
// `monthly_usd`. A new
// origin, or a cleared address, deletes the previous origin's key; a new host
// needs a new consent. Nothing here sends a request.
/** 추론 강도: the requests' top-level `reasoning_effort` (oh_my_date's `LLM_REASONING_EFFORT`). */
export type AssistantReasoningEffort = 'low' | 'medium' | 'high';

export interface AssistantSettingsInput {
  /** Empty clears the address. */
  base_url: string;
  model: string;
  /** null (보내지 않음) sends none, so the request stays as it was. */
  reasoning_effort: AssistantReasoningEffort | null;
  input_usd_per_m: number;
  output_usd_per_m: number;
  cached_input_usd_per_m: number;
}

export interface AssistantBudgetInput { daily_usd: number; monthly_usd: number }

export interface AssistantPrices { input_usd_per_m: number; output_usd_per_m: number; cached_input_usd_per_m: number }

export interface AssistantConsent { granted: boolean; host: string; at: string }

/** The limits that apply; `saved` is false while the defaults ($0.20, $5.00) do. 0 turns AI off. */
export interface AssistantBudget { daily_usd: number; monthly_usd: number; saved: boolean }

/**
 * Estimated spend of the owner's day and month (in the owner's time zone), and the tokens of that day's
 * and month's ChatGPT calls, which cost nothing here (ChatGPT 요금제의 사용량으로 셉니다).
 */
export interface AssistantSpend {
  day_usd: number; month_usd: number; daily_limit_usd: number; monthly_limit_usd: number;
  chatgpt_day_tokens: number; chatgpt_month_tokens: number;
}

export type AssistantBlocked =
  | 'extension_off' | 'planner_off' | 'no_address' | 'no_model' | 'no_key_store' | 'no_key' | 'no_consent' | 'budget_off'
  | 'unavailable'
  // In a Rhythm 계정 (PHASE8-PLAN §2.5, B36): device sync is not on, the server holds no AI key, or it cannot be reached.
  | 'sync_off' | 'server_no_ai' | 'server_offline'
  // With the provider `chatgpt` (B37): ChatGPT is not connected on this device (and no Rhythm 계정 device can run it),
  // or it is connected without ChatGPT plan usage.
  | 'chatgpt_not_connected' | 'chatgpt_plan_off';

// ChatGPT 연결 (PHASE8-PLAN §2.5, B37), on this device; 설정 › AI 도우미 shows it (C35).
// assistant_chatgpt_connect (`another`: optional, registers another ChatGPT
// account, only while not connected here) opens the system browser and waits
// up to five minutes for the sign-in, then makes `chatgpt` the provider and
// returns AssistantStatus; assistant_chatgpt_cancel stops that wait (null);
// assistant_chatgpt_disconnect (끊기, allowed while the extension is off)
// returns ChatgptSignedOut; assistant_chatgpt_models returns ChatgptModel[]
// (a request to api.openai.com); assistant_chatgpt_select_model (`model`: a
// slug of that list) and assistant_save_provider (`provider`: 'api_key' or
// 'chatgpt'; the account's in a Rhythm 계정, which its devices follow, this
// device's outside one) return AssistantStatus. Rejections have the planner
// commands' shape with codes `forbidden` (extension off), `unauthenticated`
// (refused, expired or another account: sign in again), `provider_unavailable`
// (OpenAI unreachable, or five minutes passed), `illegal_transition` (stopped)
// and issue paths `provider` and `model`. Tokens are never returned.
/** The AI the AI 도우미 uses: the account's in a Rhythm 계정, this device's outside one. */
export type AssistantProvider = 'api_key' | 'chatgpt';

/** ChatGPT on this device. Never a token. */
export interface ChatgptState {
  /** This device can keep ChatGPT credentials (an OS credential store). */
  available: boolean;
  /** Signed in here. */
  connected: boolean;
  /** The email the sign-in named, kept after 끊기 for the next sign-in. */
  email: string | null;
  /** ChatGPT plan usage was granted; without it nothing is sent. */
  plan_usage: boolean;
  /** The model slug requests name. */
  model: string | null;
  /** A sign-in waits for the browser. */
  signing_in: boolean;
}

/** A model of the ChatGPT account (`/v1/models`, the ones meant for display). */
export interface ChatgptModel { slug: string; display_name: string }

/** 끊기: `revoked` is false when OpenAI did not confirm the revocation (the tokens are cleared here anyway; the app can be disconnected in ChatGPT Settings). */
export interface ChatgptSignedOut { revoked: boolean; status: AssistantStatus }

/** The AI a Rhythm 계정's server runs pressed tasks with (the operator's key, no budget limit). Never the key. */
export interface AssistantServer {
  host: string;
  model: string;
}

export interface AssistantStatus {
  base_url: string | null;
  /** The host that receives requests and that consent names. */
  host: string | null;
  model: string;
  /** null while none is sent. */
  reasoning_effort: AssistantReasoningEffort | null;
  prices: AssistantPrices;
  key_saved: boolean;
  key_storage: boolean;
  consent: AssistantConsent | null;
  budget: AssistantBudget;
  spend: AssistantSpend;
  ready: boolean;
  /** The first thing that keeps AI manual; null when ready. */
  blocked: AssistantBlocked | null;
  /** 공지에서 요건 읽기: while `ready`, 계획 세우기 on a public notice reads it with the AI 도우미 (PlannerNoticeReading). */
  notice_requirements: boolean;
  /**
   * Who runs a pressed task: this device with its own address and key, or, in a Rhythm 계정, the account's server
   * (단계 나누기, 말로 적기 and 공지 요건 읽기 go there as AI jobs and answer as before; `host` is then the server AI's, the
   * host consent names, and the budget does not limit it).
   */
  executor: 'device' | 'server' | 'chatgpt';
  /** `api_key` (the address and key; in a Rhythm 계정 the server's AI) or `chatgpt`: then `host` is `chatgpt` (consent names it), the budget does not limit it and its spend costs 0 (ChatGPT 요금제의 사용량으로 셉니다), and in a Rhythm 계정 a device without ChatGPT has `executor` `chatgpt` (a device of the account with ChatGPT runs it while open). */
  provider: AssistantProvider;
  /** ChatGPT on this device (B37). */
  chatgpt: ChatgptState;
  /** The account server's AI once a round heard of it; null outside a Rhythm 계정, before that, or with `server_no_ai`. */
  server: AssistantServer | null;
  /** Logged in to a Rhythm 계정: `provider` is the account's (its devices follow), and with `api_key` the server's AI runs the tasks. */
  account: boolean;
}

// ---- 기기 동기화 (PHASE5-PLAN §2.7, B27; docs/SYNC.md "The sync loop and the commands") ----
// device_sync_status returns DeviceSyncStatus and reads only this device.
// A device joins by logging in to a Rhythm 계정 (below; DECISIONS U48: no
// pairing): the token goes to the OS credential store only and sync stays
// off until device_sync_merge (합치기) turns it on and runs the first round;
// a device that kept a base of that server space finds it in `choose`
// (`rejoined`) when the server went back to a backup since (DECISIONS D70).
// device_sync_now (지금 동기화) runs a round at once; how it went is the
// returned status's `problem`/`message`. device_sync_pause (`paused`:
// true pauses, false resumes) and device_sync_disconnect (이 기기 연결 끊기:
// the server revokes this device when reachable, the token and what this
// device kept of the server go, every record stays) return the status too.
// device_sync_conflicts (`limit`: how many, 200 unless given) returns
// DeviceSyncConflict[] (the newest first; the log keeps every entry not
// reverted for 30 days) and device_sync_revert_conflict (`id`, `limit`)
// puts this device's value back as a new change and returns the list again. device_sync_devices returns
// DeviceSyncDevice[]; device_sync_revoke_device (`id`, another device)
// returns the devices again. Rejections are DeviceSyncError (Korean
// messages; issue paths `code`, `name`, `id`). The runner also
// emits `device-sync://status` (DeviceSyncStatus) whenever the status moves
// and `device-sync://changed` (DeviceSyncChanged) after a round wrote
// records here, so open screens read again.
// The choices (B28; PHASE5-PLAN §2.7, §2.8): on a paired device with sync
// off, device_sync_preview (합치기 미리 보기) returns DeviceSyncPreview and
// writes nothing; device_sync_merge (합치기) and
// device_sync_start_from_server (서버 자료로 시작) make a local backup first
// (the status's `local_backup`). In `choose` (after a restore here, or of
// the server: `choose_reason`), device_sync_match_server (이 기기를 서버에
// 맞추기, also from `stopped`, `on`, `paused`; local backup first) or
// device_sync_upload_restored (복원한 자료를 서버에 올리기 / 이 기기의 자료를
// 서버에 올리기; the server backs itself up first) return the status;
// nothing is pulled or pushed before one of them. device_sync_check (요약값
// 확인, `on` or `paused`) returns DeviceSyncCheck.
// Rhythm 계정 (PHASE8-PLAN §2.3, §2.8; B34): how a device joins. device_sync_account_login (`account` 아이디,
// `password`, `name` of this device) and device_sync_account_redeem (초대
// 코드로 시작: `account`, `code`, `password` of at least 10 characters in
// its Unicode NFC form, `name`) take no address: they go to the account
// server the backend names (DECISIONS U48; a development build may name
// another), an invitation on a logged-in device to the server it is logged
// in to. They end paired, sync off
// until device_sync_merge or device_sync_start_from_server, and the status
// has `account`. The password never leaves the device and the account key
// stays in the OS credential store; both take a second or two (Argon2id).
// Redeeming a reset invitation on a device logged in to that account keeps
// its key (the secrets and the other devices stay); on any other device it
// makes a new key, and the server drops the account's secrets and every
// other device. device_sync_account_change_password (`current`, `password`)
// keeps the key. device_sync_account_forget_key (서버에서 열쇠 지우기) and
// device_sync_account_supply_key (열쇠 보내기) return the status; while sync
// is on, the runner sends the key whenever the server's core needs it,
// unless this device forgot it. 로그아웃 is device_sync_disconnect: the token
// and the key go, the base of the next merge stays. Issue paths add
// `account`, `password` and `current`.
export type DeviceSyncState = 'off' | 'on' | 'paused' | 'choose' | 'upgrade' | 'revoked' | 'stopped';

/**
 * Why rounds are failing while sync is on (`no_token`, `no_token_store` also while paused); in `stopped`,
 * why the server would not take this device's changes: `too_large` (their size) or `server` (their form).
 */
export type DeviceSyncProblem =
  | 'offline' | 'unauthorized' | 'no_token' | 'no_token_store' | 'not_a_server' | 'server' | 'too_large'
  | 'busy' | 'storage';

export interface DeviceSyncStatus {
  state: DeviceSyncState;
  /** Logged in to a server (off and paired: waiting for 합치기). */
  paired: boolean;
  origin: string | null;
  device_name: string | null;
  /** A round is running (동기화 중). */
  syncing: boolean;
  /** The last round could not reach the server (오프라인). */
  offline: boolean;
  /** This device's changes not pushed yet (보내지 않은 변경). */
  pending: number;
  /** Lost values not reverted. */
  conflicts: number;
  last_success_at: string | null;
  last_attempt_at: string | null;
  problem: DeviceSyncProblem | null;
  /** What to tell the person about the state or the problem, in Korean. */
  message: string | null;
  /** This device can keep the token in an OS credential store. */
  token_storage: boolean;
  token_saved: boolean;
  /** This device's clock minus the server's in minutes, when more than 5 apart ("이 기기의 시계가 서버와 N분 다릅니다"). */
  clock_skew_minutes: number | null;
  /**
   * In `choose`: `restored` (a backup restored on this device: 이 기기를 서버에 맞추기 / 복원한 자료를 서버에 올리기),
   * `server_restored` (the server went back to a backup: 이 기기를 서버에 맞추기 / 이 기기의 자료를 서버에 올리기)
   * or `rejoined` (the server went back while this device was disconnected, and it paired again: the same two).
   */
  choose_reason: 'restored' | 'server_restored' | 'rejoined' | null;
  /** The newest local backup a choice made first, to restore from 설정 › 백업. */
  local_backup: DeviceSyncBackup | null;
  /** The Rhythm 계정 this device logged in to; absent when it is not logged in (or its credential store cannot say now). */
  account?: DeviceSyncAccount;
}

/** A logged-in device's account (never its key). */
export interface DeviceSyncAccount {
  /** 아이디. */
  name: string;
  /** This device sends the account key when the server's core needs it (false after 서버에서 열쇠 지우기). */
  supply_key: boolean;
  /**
   * 서버 작업: `held` (동작 중) or `needed` (열쇠를 기다리는 중: a logged-in device that syncs sends it) at the
   * last look; null before this device asked since the app opened. 서버에 닿지 않음 is the status's `offline`.
   */
  server_key: 'held' | 'needed' | null;
  /** The server refused this device's key: another device set a new one (로그아웃, then 로그인). */
  key_refused: boolean;
  /**
   * A device of the account asked the server to forget the key (서버에서 열쇠 지우기): no device sends it
   * until one presses 열쇠 보내기, as this device last heard (F2a; the server keeps it account-wide, K3).
   */
  key_forgotten: boolean;
  /** Sync is on and nothing went through for more than five minutes: 동기화가 끊겼습니다 · 마지막 동기화 (last_success_at). */
  disconnected: boolean;
  /**
   * The account's 사이버캠퍼스 on its server while the account keeps the eClass login there (B35), as a round
   * last heard; null otherwise. The sidebar's 마지막 확인 reads it, since such a device never fetches itself.
   */
  server_campus: DeviceSyncServerCampus | null;
}

/** runner.rs `ServerCampus`. */
export interface DeviceSyncServerCampus {
  /** When the server's last 사이버캠퍼스 fetch went through (RFC 3339); null before its first, or before this device heard. */
  last_success_at: string | null;
}

/** A local backup in `<data folder>/device-sync-backups/` (the newest three are kept). */
export interface DeviceSyncBackup {
  path: string;
  name: string;
  created_at: string;
}

/** One record type's part of a DeviceSyncPreview. */
export interface DeviceSyncPreviewKind {
  kind: string;
  /** What it is, in Korean (할 일, 공지 상태, …). */
  label: string;
  server_only: number;
  local_only: number;
  differing: number;
  deleted_here: number;
  changed_here: number;
  removed_here: number;
  /** Entries the merge would write to the conflict list for records of this type. */
  conflicts: number;
}

/**
 * 합치기 미리 보기: what 합치기 would do. A record on one side only stays; one under one key with different
 * values (`differing`) is merged value by value; this device's records the server deleted (`deleted_here`)
 * go here too. A device that kept a base of the server's records (paired again after 이 기기 연결 끊기, or a
 * restored backup's) merges three ways from it: what only this device changed since goes up
 * (`changed_here`), what it removed since is removed on the server (`removed_here`), and `differing`
 * counts only records both sides changed apart. What goes to the conflict list (`conflicts`) the preview
 * counts by running the merge itself and rolling it back: a differing record may lose nothing (only a
 * later-wins value such as a time differs), and the planner's repair after the merge may log a value of a
 * record that differed in nothing (a task moved from this device's Inbox to the server's).
 */
export interface DeviceSyncPreview {
  /** The server holds nothing yet: 합치기 sends all of this device's records. */
  server_empty: boolean;
  server_records: number;
  local_records: number;
  server_only: number;
  local_only: number;
  differing: number;
  deleted_here: number;
  changed_here: number;
  removed_here: number;
  /**
   * Entries the merge would write to this device's conflict list: each value of this device the server's
   * kept (by the merge, or by the planner's repair after it) and each record of this device a deletion
   * took. 0 when 합치기 would not merge (`waits_for_choice`) or could not apply the server's records.
   */
  conflicts: number;
  /** Of `conflicts`, records a deletion took: listed with this device's content, never brought back. */
  deleted_conflicts: number;
  /**
   * This device keeps a base of a server epoch the server has left (it went back to a backup since): 합치기
   * would not merge but wait in 고르기 (DECISIONS D70); the counts are of a merge that will not happen.
   */
  waits_for_choice: boolean;
  /** By record type, only the types with something to say. */
  kinds: DeviceSyncPreviewKind[];
}

/** 요약값 확인. `different`: this device holds other records than the server (이 기기를 서버에 맞추기 mends it); `unsettled`: not caught up yet. */
export interface DeviceSyncCheck {
  result: 'same' | 'different' | 'unsettled';
  local_records: number;
  server_records: number;
  cursor: number;
  head: number;
  pending: number;
}

/** device-sync://changed: what a round wrote here. */
export interface DeviceSyncChanged {
  pulled: number;
  written: number;
  pushed: number;
  conflicts: number;
  /** Plans whose blocks ahead gave way to another plan's (다시 맞추기 필요). */
  replan: string[];
  /** Pairs of terms whose dates overlap now. */
  overlapping_terms: [string, string][];
}

/** One value this device lost to the server's. */
export interface DeviceSyncConflict {
  id: number;
  /** The record type (`task`, `notice_state`, …). */
  kind: string;
  /** What the record is, in Korean (할 일, 노트, …). */
  label: string;
  /** The record's title or name as this device holds it now. */
  title: string | null;
  key: string[];
  /** null: another device's deletion won over this device's whole record (never revertible). */
  field: string | null;
  mine: unknown;
  kept: unknown;
  at: string;
  reverted_at: string | null;
  revertible: boolean;
}

export interface DeviceSyncDevice {
  id: string;
  name: string;
  paired_at: string;
  last_seen_at: string;
  revoked_at: string | null;
  /** This device. */
  current: boolean;
}


// 서버에서 휴대폰 알림 받기 (PHASE8-PLAN §2.6, §2.8; N5): the phone's server push, on a Rhythm
// 계정 only, off by default, its choice on the phone alone. device_sync_push_status() and
// device_sync_push_set(enabled) return DevicePushStatus; on the desktop the status is
// unavailable with its reason and the switch refuses (`phone_only`). Turning it on asks Firebase
// for this phone's token, draws a push key and registers both with the account's server
// (`push_unavailable` with the status's reason, `push_failed` when Firebase or the phone's key
// store refused, or a server refusal); turning it off unregisters and deletes the token and the
// key. 로그아웃 turns it off too.
/** device_sync/push_opened.rs `PushOpened`: a tapped server push, taken once by the phone's page (F2a). */
export interface PushOpened {
  /** The push's target: `notice/<source>/<external id>`, `task/…`, `replan/<proposal>` or `overload/<Monday>`. */
  target: string;
  /** For a notice's target, the notice in this phone's archive outside 휴지통; null when it has none. */
  document_id: number | null;
}

export interface DevicePushStatus {
  /** This phone can receive server push: false on the desktop, in an APK built without push, on a phone without Google Play services, logged out, or when the server sends no push. */
  available: boolean;
  /** Why not, in Korean; null when available. */
  reason: string | null;
  /** The person turned it on here. */
  enabled: boolean;
  /** The server holds this phone's registration; null when push is off or the server was not reached. */
  registered: boolean | null;
}

// 서버가 확인합니다 (PHASE8-PLAN §2.1, §2.6; B38): on a Rhythm 계정 the server's core runs 다시 맞추기
// detection and the 과부하 주 check and pushes the computed alerts to the account's phones, so the
// device runs neither check; the switches are the account's (server_settings). The command
// device_sync_server_checks() returns ServerChecks; device_sync_server_checks_set(input) saves
// ServerChecksInput on a logged-in device only (not_logged_in otherwise). Turning a phone's server
// push on turns serverAlerts on. The target a pushed notification's tap carries
// (device-sync://push-opened): notice/<source>/<external id>, task/<course key>/<category>/<item id>,
// replan/<proposal id>, overload/<the week's Monday, YYYY-MM-DD>.
export interface ServerChecks {
  /** Logged in to a Rhythm 계정: the server runs the checks (서버가 확인합니다) and the switches are the account's. */
  on_server: boolean;
  replan_detection: boolean;
  overload_check: boolean;
  server_alerts: boolean;
  /**
   * The server also pushes the shared feed's new notices (`serve --feed`, E1), as its status said at this
   * device's last round: a phone that takes the server's pushes then announces none of the feed's itself.
   */
  feed_alerts: boolean;
}
export interface ServerChecksInput { replanDetection: boolean; overloadCheck: boolean; serverAlerts: boolean }

export type DeviceSyncErrorCode =
  | 'validation_failed' | 'maintenance' | 'storage' | 'not_paired' | 'already_paired' | 'wrong_state'
  | 'offline' | 'unauthorized' | 'revoked' | 'not_found' | 'upgrade'
  | 'server' | 'not_a_server' | 'no_token' | 'no_token_store' | 'token_store' | 'this_device'
  | 'cannot_revert' | 'backup' | 'busy' | 'cannot_apply'
  // Rhythm 계정
  | 'login_failed' | 'login_locked' | 'invite_failed' | 'invite_locked' | 'rate_limited' | 'account_disabled'
  | 'key_mismatch' | 'key_unreadable' | 'not_account_server' | 'not_logged_in' | 'wrong_password' | 'derivation'
  | 'crypto'
  // 서버에서 휴대폰 알림 받기
  | 'push_unavailable' | 'push_failed' | 'phone_only';

export interface DeviceSyncError {
  code: DeviceSyncErrorCode;
  message: string;
  issues: { path: 'origin' | 'code' | 'name' | 'id' | 'account' | 'password' | 'current'; message: string }[];
}

// ---- Planner 말로 적기 (PHASE3-PLAN B14, SERVER-SPEC §3.17) ----
// planner_parse_tasks and planner_parse_commitments take `capture` and
// `requestId` (1 to 64 ASCII letters, digits, - or _; crypto.randomUUID()
// fits) and wait while the AI 도우미 reads the note (about 50 s at most).
// Nothing but the AI run and its spend is stored: the screen adds the drafts
// the person keeps with planner_create_task (`due_at` or `due_date` as the
// draft has it) and planner_create_commitment (asking for a time first when
// `start_at` is null). planner_cancel_parse (`requestId`) stops that read
// and waits up to 5 s for it; the read then rejects with `llm_unavailable`
// and "읽기를 취소했습니다.". Rejections: `forbidden` while the planner
// extension is off; `validation_failed` at `/text`, `/time_zone` or
// `request_id`; `llm_unavailable` when the AI 도우미 cannot be used
// (nothing is sent; the message says what to set, as AssistantStatus.blocked
// does), failed, timed out or was stopped (cancel, an extension turned off,
// changed settings, backup or restore); `budget_exceeded` once the day's or
// the month's AI budget is used up.
export interface PlannerCaptureInput {
  /** 1 to 500 characters, not only spaces. */
  text: string;
  /** The IANA zone of the note's dates and times; without it the owner's (tasks) or the available hours' (appointments). */
  time_zone?: string;
}

export type PlannerTaskDraftNote = 'date_assumed' | 'meridiem_assumed' | 'due_dropped';

/** A task to offer: due at `due_at` (a time was read), all day on `due_date` (a date only), or neither. */
export interface PlannerTaskDraft { title: string; due_at: string | null; due_date: string | null; notes: PlannerTaskDraftNote[] }

/** At most ten drafts in the note's order; `leftover` is what was not read as a to-do (empty when everything was). */
export interface PlannerTaskCapture { drafts: PlannerTaskDraft[]; leftover: string }

export type PlannerCommitmentDraftNote = 'duration_defaulted' | 'repeats_weekly' | 'date_assumed' | 'meridiem_assumed';

/** An appointment to offer; `start_at` and `end_at` are both null when the note gave no time. */
export interface PlannerCommitmentDraft {
  title: string;
  time_zone: string;
  /** The local start date (for a weekly one, the first listed weekday). */
  date: string;
  /** `FREQ=WEEKLY;BYDAY=…` with an optional `;UNTIL=YYYYMMDD`. */
  rrule: string | null;
  start_at: string | null;
  end_at: string | null;
  notes: PlannerCommitmentDraftNote[];
}

/** At most ten drafts; `leftover` also holds the items that could not be offered, as "title (date time)". */
export interface PlannerCommitmentCapture { drafts: PlannerCommitmentDraft[]; leftover: string }

// ---- Planner 공지 요건 읽기 (PHASE4-PLAN §2.6, B18; DECISIONS D9, D44) ----
// planner_read_notice takes `documentId` (a notice) and `requestId` (as
// 말로 적기's) and waits while the AI 도우미 reads the notice's current title
// and text, masked and cut to 16 KiB, with the dates Rhythm found in it
// (about 100 s at most); the AI chooses the deadline among those dates and
// counts none itself. Nothing but the AI run and its spend is stored: pass
// `intake` to planner_start_intake as its `intake`. planner_cancel_parse
// (`requestId`) stops the read as it stops a note's. Rejections, nothing sent
// unless said: `forbidden` while the planner extension is off or for a
// Cybercampus course notice (never sent to the AI); `validation_failed` at
// `request_id`, or at `document_id` for a notice without text (only images
// or files) or one too long to read; `not_found` for an unknown notice;
// `illegal_transition` for one in 휴지통; `llm_unavailable` when the AI
// 도우미 cannot be used or AssistantStatus.notice_requirements is off (the
// message says what to set), or after sending when it failed, timed out or
// was stopped (cancel, an extension turned off, changed settings, the switch
// turned off, backup or restore); `budget_exceeded` once the day's or the
// month's AI budget is used up. On any of them 계획 세우기 keeps Rhythm's own
// prefill (noticePlan).

/** planner_start_intake argument `intake`, prefilled: the input with every field (the unread ones null) and the notice as the origin. */
export interface PlannerNoticeIntake { input: PlannerIntakeInputView; origin: PlannerTaskOrigin }

/**
 * What became of the deadline: `picked` (the intake is due then: `due_at`
 * for a time, else `due_date`, Korean time), `none` (no submission deadline
 * among the dates, or none found), `refused` (the AI named a date the
 * notice does not have) or `past` (the date it chose has passed). Only
 * `picked` fills the due; `date` is the chosen date for `picked` and `past`.
 */
export interface PlannerNoticeDeadline { state: 'picked' | 'none' | 'refused' | 'past'; date: NoticeDate | null }

/** planner_read_notice: the AI 도우미's reading of a public notice; every text is the AI's, ready to show as text. */
export interface PlannerNoticeReading {
  intake: PlannerNoticeIntake;
  /** ≤300. */
  summary: string;
  /** ≤8, each ≤200; one `- ` line each in the description after the summary. */
  requirements: string[];
  /** ≤6, each ≤150; the deliverable (one `- ` line each when more than one). */
  deliverables: string[];
  /** ≤3, each ≤200. */
  notes: string[];
  deadline: PlannerNoticeDeadline;
  /** Only the beginning of the text was read (over 16 KiB once masked). */
  truncated: boolean;
  /** The notice was not opened since its last revision: only the feed's excerpt was read (its dates come from the whole notice). */
  excerpt_only: boolean;
}

// ---- 생활 정보 (the `campus` extension; PHASE4-PLAN §2.7, B19, B23; DECISIONS D45, D46, U26) ----
// campus_status reads the state below. campus_save_settings (`settings`, all
// four switches; refused while the extension is off) saves 설정 › 생활 정보's
// switches; turning 학사 일정 or 학생식당 식단 off stops its 받기 in flight.
// campus_fetch_calendar (`year`, an academic year 2000–2100) reads robots.txt
// and that year's page on www.sogang.ac.kr now (at most one more page when
// the year sits on another tab) and replaces that year's rows; it answers
// with the status, or rejects with the Korean message, which the status also
// keeps in `calendar.last` (a cancelled 받기 records nothing). Refused before
// any request: the extension or 학사 일정 off, a year out of range, another
// 받기 running, backup or restore. campus_cancel_fetch stops the 학사 일정
// 받기 in flight, whose campus_fetch_calendar then rejects.
// campus_fetch_cafeteria (no arguments) reads robots.txt and the 학생식당's
// menu of this week and the next (one POST a week) now and replaces those
// weeks; it answers or rejects like campus_fetch_calendar and keeps how it
// ended in `cafeteria.last`. Refused before any request: the extension or
// 학생식당 식단 off, another 식단 받기 running (the automatic one too), backup
// or restore. campus_cancel_cafeteria stops it. The only request nobody
// presses for is 하루 한 번 자동으로 받기 (`cafeteria_daily`, off): while
// the app is open, the same 식단 받기 at most once a day.

/** 설정 › 생활 정보's switches. */
export interface CampusSettings {
  /** 학사 일정 (on): rows are shown and 받기 is allowed. */
  academic_calendar: boolean;
  /** 기숙사 식단 (off): the dormitory's weekly menu posts are shown. */
  dorm_menu: boolean;
  /** 학생식당 식단 (off): the 학생식당's menu is shown and 식단 받기 is allowed. */
  cafeteria_menu: boolean;
  /** 하루 한 번 자동으로 받기 (off): while the app is open, 식단 받기 runs once a day on its own (with 학생식당 식단 on). */
  cafeteria_daily: boolean;
}

/** An academic year read from the page. */
export interface CampusCalendarYear {
  year: number;
  /** UTC, RFC 3339. */
  fetched_at: string;
  events: number;
  /** Rows left out: a date not in the page's regular form or not on its written weekday, or an empty or overlong name. */
  skipped: number;
}

/** How the last 받기 ended. */
export interface CampusCalendarAttempt {
  year: number;
  /** UTC, RFC 3339. */
  at: string;
  result: 'ok' | 'failed';
  error: string | null;
}

export interface CampusStatus {
  /** The `campus` extension. */
  enabled: boolean;
  /** The `sogang_notices` extension, whose feed brings the menu posts: off, no new post arrives. */
  notices_enabled: boolean;
  settings: CampusSettings;
  calendar: {
    /** A 받기 is running. */
    fetching: boolean;
    /** Newest first. */
    years: CampusCalendarYear[];
    /** The academic years the page offered at its last read, newest first; empty before the first 받기. */
    offered_years: number[];
    last: CampusCalendarAttempt | null;
  };
  cafeteria: {
    /** A 식단 받기 is running, the person's or the automatic one. */
    fetching: boolean;
    /** The latest weeks read, newest first. */
    weeks: CampusCafeteriaWeekSummary[];
    last: CampusCafeteriaAttempt | null;
  };
}

/** A week of the 학생식당's menu read. */
export interface CampusCafeteriaWeekSummary {
  /** The week's Monday, a local day. */
  monday: string;
  /** UTC, RFC 3339. */
  fetched_at: string;
  /** Days with at least one dish. */
  days: number;
  /** Corners with dishes over the week. */
  items: number;
  /** Corners left out: a name or dishes too long to be the school's (never shortened or guessed). */
  skipped: number;
}

/** How the last 식단 받기 ended. */
export interface CampusCafeteriaAttempt {
  /** UTC, RFC 3339. */
  at: string;
  /** 하루 한 번 자동으로 받기 started it. */
  automatic: boolean;
  result: 'ok' | 'failed';
  error: string | null;
}

/** campus_cafeteria (`from`, `to`: local days, at most 62 apart): the 학생식당's menu. A day of a week in `weeks` that is missing from `days` had no menu (a weekend, a holiday, a week not posted when it was read); a day of no week in `weeks` was not read. Empty, with `on` false, while 생활 정보 or 학생식당 식단 is off. No price or allergy information: the school's answer has none. */
export interface CampusCafeteria {
  on: boolean;
  weeks: CampusCafeteriaWeek[];
  days: CampusCafeteriaDay[];
  last: CampusCafeteriaAttempt | null;
}

export interface CampusCafeteriaWeek {
  monday: string;
  /** UTC, RFC 3339. */
  fetched_at: string;
  /** The week's origin note as plain text lines; may be empty. */
  origin: string;
}

export interface CampusCafeteriaDay {
  day: string;
  /** Each corner's dishes in the school's order. */
  items: CampusCafeteriaItem[];
}

export interface CampusCafeteriaItem {
  /** The school's corner name ("우정한식"); may be empty. */
  corner: string;
  /** Plain text, one dish line per line. */
  menu: string;
}

/** campus_events (`from`, `to`: local days, at most 400 apart): rows overlapping the range by first day, all-day; none while 생활 정보 or 학사 일정 is off. A suggested term start is a row titled exactly `개강`. */
export interface CampusEvent {
  id: number;
  /** The academic year whose page listed it. */
  year: number;
  start_day: string;
  /** Equal to start_day for one day. */
  end_day: string;
  /** Text only. */
  title: string;
}

/** campus_dorm_menu (`from`, `to`: local days, at most 62 apart): menu posts whose week overlaps the range, first week first; none while 생활 정보 or 기숙사 식단 is off. Open one in the reader like any notice (archive_document's `id`); its menu is an image the reader fetches on open. */
export interface CampusDormMenu {
  document_id: number;
  title: string;
  start_day: string;
  end_day: string;
  published_at: string;
}
