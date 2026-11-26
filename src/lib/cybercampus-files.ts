import { invoke } from '@tauri-apps/api/core';
import { save } from '@tauri-apps/plugin-dialog';
import { isAndroid } from './platform';
import { exportFile, exportTarget } from './phone-files';
import type { CybercampusSavedFile } from './types';

function size(bytes: number) {
  return bytes < 1024 * 1024 ? `${Math.max(1, Math.round(bytes / 1024))} KB` : `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

/**
 * Saves one eClass file (a 강의자료 file or a 강의계획서) where the person picks: the desktop's save dialog, or on the
 * phone the document picker after the download (phone-files.ts's export target, then the download into it, then its
 * export, as a backup is saved). The file is downloaded only now and Rhythm keeps no copy of it. Answers what to say,
 * or '' when the person backed out of the dialog.
 */
export async function saveCybercampusFile(courseKey: string, url: string, name: string): Promise<string> {
  if (isAndroid) {
    const destination = await exportTarget(name);
    const saved = await invoke<CybercampusSavedFile>('cybercampus_save_file', { courseKey, url, destination });
    const result = await exportFile(destination);
    return result.saved ? `${result.name ?? name} 파일을 저장했습니다. (${size(saved.bytes)})` : '';
  }
  const destination = await save({ title: '사이버캠퍼스 파일 저장', defaultPath: name });
  if (!destination) return '';
  const saved = await invoke<CybercampusSavedFile>('cybercampus_save_file', { courseKey, url, destination });
  return `${name} 파일을 저장했습니다. (${size(saved.bytes)}) Rhythm은 이 파일을 따로 보관하지 않습니다.`;
}
