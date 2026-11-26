import type { Extension } from './types';

// What each built-in extension adds to the shell. The backend owns whether an
// extension is on; this only maps its id to UI. Entries without `extension`
// are the core shell and are always shown.
export type SettingsPane = 'extensions' | 'general' | 'planner' | 'semester' | 'assistant' | 'boards' | 'cybercampus' | 'campus' | 'personalization' | 'ai' | 'notifications' | 'device-sync' | 'data';

export const navigation: { id: string; label: string; extension?: string }[] = [
  { id: 'today', label: '오늘' },
  // The planner's tasks sit right below 오늘, its partner for the day (DECISIONS D17).
  { id: 'todos', label: '할 일', extension: 'planner' },
  // The planner's notes, linked to its goals, folders and tasks (PHASE3-PLAN §2.8).
  { id: 'notes', label: '노트', extension: 'planner' },
  { id: 'inbox', label: '받은 소식', extension: 'sogang_notices' },
  { id: 'search', label: '탐색', extension: 'search' },
  { id: 'bookmark', label: '보관함', extension: 'saved' },
  // AI categories with the deadlines found in each notice (#87).
  { id: 'opportunities', label: '기회', extension: 'ai' },
  { id: 'tasks', label: '과제·마감', extension: 'cybercampus' },
  { id: 'calendar', label: '캘린더', extension: 'calendar' },
  { id: 'studium', label: '열람실', extension: 'studium' },
  // App shows it only while a source extension is on or it still holds notices.
  { id: 'trash', label: '휴지통' },
];

export const settingsPanes: { id: SettingsPane; label: string; icon: string; extension?: string }[] = [
  { id: 'extensions', label: '확장 기능', icon: 'extensions' },
  { id: 'general', label: '일반', icon: 'settings' },
  { id: 'planner', label: '계획', icon: 'clock', extension: 'planner' },
  // 학기 (DECISIONS D38): terms, timetables and exams over the planner, so it follows 계획.
  { id: 'semester', label: '학기', icon: 'calendar', extension: 'semester' },
  // AI 도우미 (DECISIONS D24) helps the planner, so it follows 계획.
  { id: 'assistant', label: 'AI 도우미', icon: 'cpu', extension: 'assistant' },
  { id: 'boards', label: '게시판', icon: 'boards', extension: 'sogang_notices' },
  { id: 'cybercampus', label: '사이버캠퍼스', icon: 'tasks', extension: 'cybercampus' },
  // 생활 정보 (DECISIONS D45): the academic calendar and the dormitory's menu posts, school information like the two above.
  { id: 'campus', label: '생활 정보', icon: 'info', extension: 'campus' },
  { id: 'personalization', label: '개인화', icon: 'person', extension: 'recommendations' },
  { id: 'ai', label: 'AI', icon: 'cpu', extension: 'ai' },
  { id: 'notifications', label: '알림·백그라운드', icon: 'bell', extension: 'proactive' },
  // 기기 동기화 (DECISIONS D55) is the data layer's, not an extension's, so it is always listed, next to the data pane.
  { id: 'device-sync', label: '기기 동기화', icon: 'refresh' },
  { id: 'data', label: '데이터 및 정보', icon: 'database' },
];

// Extensions that own archive sources, with the settings pane for their boards.
export const sourceExtensions: { id: string; pane: SettingsPane }[] = [
  { id: 'sogang_notices', pane: 'boards' },
  { id: 'cybercampus', pane: 'cybercampus' },
];

export function enabledExtensions(extensions: Extension[] | undefined): Set<string> {
  return new Set((extensions ?? []).filter((extension) => extension.enabled).map((extension) => extension.id));
}

export function contributed<T extends { extension?: string }>(items: T[], enabled: Set<string>): T[] {
  return items.filter((item) => !item.extension || enabled.has(item.extension));
}
