import { invoke } from '@tauri-apps/api/core';
import { isAndroid } from './platform';
import type { FileImported, FileSaved, RestorePrevious } from './types';

// Files in and out of the phone app (PHASE6-PLAN §2.6, DECISIONS D62, D73, D74). Android has no
// file dialogs: the app writes a file at a path in its private cache and the document picker's
// "create" saves it where the person picks (the cache copy goes either way), and a document picked
// with "open" is copied into the cache for the app to read. Attachments open in an app the person
// picks, except installers and formats that run, which can only be saved. These commands are the
// phone's alone: only this module names them, every call refuses off the phone, and the desktop's
// capability does not grant them (tests/capabilities.test.mjs). The desktop keeps its file dialogs.

const desktop = '휴대폰 앱에서만 쓰는 기능입니다.';

function phoneOnly() {
  // Rejected as the backend rejects, with words archiveError shows.
  if (!isAndroid) throw desktop;
}

/** A fresh path in the cache for a file the app is about to write, named `name`. */
export async function exportTarget(name: string): Promise<string> {
  phoneOnly();
  return invoke<string>('files_export_target', { name });
}

/** Lets the person save the file written at an `exportTarget` path; `saved` is false when they backed out. */
export async function exportFile(path: string): Promise<FileSaved> {
  phoneOnly();
  return invoke<FileSaved>('files_export', { path });
}

/** Lets the person pick a backup, copied into the cache; null when they closed the picker. */
export async function importBackup(): Promise<FileImported | null> {
  phoneOnly();
  return invoke<FileImported | null>('files_import', { kind: 'backup' });
}

/** Opens a downloaded attachment in the app the person picks; refused for installers and formats that run. */
export async function viewResource(id: number): Promise<void> {
  phoneOnly();
  await invoke('files_view_resource', { id });
}

/** Saves a downloaded attachment where the person picks. */
export async function saveResource(id: number): Promise<FileSaved> {
  phoneOnly();
  return invoke<FileSaved>('files_save_resource', { id });
}

/** The data finished restores left on the phone, which the app removes a week after the restore. */
export async function previousData(): Promise<RestorePrevious> {
  phoneOnly();
  return invoke<RestorePrevious>('backup_previous_data');
}

/** Removes that data now; answers what is left. */
export async function removePreviousData(): Promise<RestorePrevious> {
  phoneOnly();
  return invoke<RestorePrevious>('backup_remove_previous_data');
}

/** Today's date in a file name: `Rhythm-2026-11-25.rhythm-backup`. */
export function datedName(stem: string, extension: string, now = new Date()): string {
  const day = `${now.getFullYear()}-${String(now.getMonth() + 1).padStart(2, '0')}-${String(now.getDate()).padStart(2, '0')}`;
  return `${stem}-${day}.${extension}`;
}
