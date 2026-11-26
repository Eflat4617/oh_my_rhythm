<script lang="ts">
  import { onMount } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { save, open } from '@tauri-apps/plugin-dialog';
  import { archiveError, archiveSize, timeOptions } from './archive-format';
  import { clock } from './clock.svelte';
  import { confirmAction } from './confirm';
  import { isAndroid } from './platform';
  import { datedName, exportFile, exportTarget, importBackup, previousData, removePreviousData } from './phone-files';
  import type { FileImported, PlatformCapabilities, RestorePrevious } from './types';
  import Hint from './Hint.svelte';

  let { desktop }: { desktop: boolean } = $props();
  type BackupPreview = {
    format_version: number;
    created_at: string;
    database_schema: number;
    documents: number;
    resources: number;
    resource_bytes: number;
    includes_model_weights: boolean;
  };
  let preview = $state<BackupPreview | null>(null);
  let selected = $state<string | null>(null);
  let busy = $state(false);
  let cancelling = $state(false);
  let operationId = $state<string | null>(null);
  let error = $state('');
  let notice = $state('');
  let restoreAvailable = $state<boolean | null>(null);
  let restoreReason = $state('');
  // The phone has no file dialogs (PHASE6-PLAN §2.6, DECISIONS D62): a backup is made in the app's
  // cache and Android's document picker saves it where the person picks, and a backup to restore is
  // picked there and copied into the cache first. `picker` is whether the picker loaded (null until
  // read), `selectedName` the picked file's own name (its cache path means nothing to the person),
  // and `picking` the time the picker is open, which 작업 취소 cannot stop. The desktop is as it was.
  const phone = isAndroid;
  let picker = $state<{ available: boolean; reason: string } | null>(null);
  let selectedName = $state('');
  let selectedBytes = $state(0);
  let picking = $state(false);
  // What finished restores left on the phone (DECISIONS D74): the app removes it at the first start a
  // week after the restore, and shows its size until then with a way to remove it now.
  let previous = $state<RestorePrevious | null>(null);
  let previousError = $state('');
  let removing = $state(false);
  onMount(() => {
    if (desktop) void checkRestoreSupport();
    if (desktop && phone) { void checkPicker(); void readPrevious(); }
  });
  async function checkPicker() {
    try {
      const support = (await invoke<PlatformCapabilities>('platform_capabilities')).document_picker;
      picker = { available: support.available, reason: support.reason ?? '' };
    } catch (reason) { picker = { available: false, reason: archiveError(reason) }; }
  }
  async function readPrevious() {
    previousError = '';
    try { previous = await previousData(); }
    catch (reason) { previous = null; previousError = archiveError(reason); }
  }
  async function removePrevious() {
    if (!previous?.folders || busy || removing) return;
    error = ''; notice = '';
    let confirmed: boolean;
    try {
      confirmed = await confirmAction(`복원하기 전 자료 ${archiveSize(previous.bytes)}를 지금 지울까요? 지운 자료는 되살릴 수 없습니다. 지금 쓰는 Rhythm 자료는 그대로 남습니다.`, '지우기');
    } catch (reason) {
      error = `${archiveError(reason)} 확인 창을 열지 못해 지우지 않았습니다.`;
      return;
    }
    if (!confirmed || busy) return;
    removing = true;
    try {
      previous = await removePreviousData();
      if (previous.folders) error = '복원하기 전 자료의 일부를 지우지 못했습니다. 잠시 뒤 다시 시도해 주세요.';
      else notice = '복원하기 전 자료를 지웠습니다.';
    } catch (reason) { error = archiveError(reason); }
    finally { removing = false; }
  }
  async function checkRestoreSupport() {
    restoreAvailable = null;
    try { await invoke('backup_restore_support'); restoreAvailable = true; restoreReason = ''; }
    catch (reason) { restoreAvailable = false; restoreReason = archiveError(reason); }
  }
  function createdAt(value: string) {
    const seconds = Number(value);
    return Number.isFinite(seconds) ? new Intl.DateTimeFormat('ko-KR', { year: 'numeric', month: 'numeric', day: 'numeric', ...timeOptions(clock.format, true) }).format(new Date(seconds * 1000)) : value;
  }
  // To the minute, which is all a week's deadline needs.
  function minute(value: string) {
    const seconds = Number(value);
    return Number.isFinite(seconds) ? new Intl.DateTimeFormat('ko-KR', { year: 'numeric', month: 'numeric', day: 'numeric', ...timeOptions(clock.format) }).format(new Date(seconds * 1000)) : value;
  }
  function startOperation() {
    const id = crypto.randomUUID();
    operationId = id;
    busy = true;
    cancelling = false;
    error = '';
    notice = '';
    return id;
  }
  function finishOperation(id: string) {
    if (operationId === id) operationId = null;
    busy = false;
    cancelling = false;
  }
  async function cancelOperation() {
    const id = operationId;
    if (!id || !busy || cancelling) return;
    cancelling = true;
    try {
      const accepted = await invoke<boolean>('backup_cancel', { operationId: id });
      notice = accepted
        ? '취소를 요청했습니다. 진행 중인 작업을 안전하게 정리하고 있습니다.'
        : '이미 파일 확정 단계에 들어가 취소할 수 없습니다. 작업이 끝날 때까지 기다려 주세요.';
    } catch (reason) {
      cancelling = false;
      error = archiveError(reason);
    }
  }
  async function createBackup() {
    if (!desktop || busy) return;
    if (phone) return createOnPhone();
    error = ''; notice = '';
    let destination: string | null;
    try {
      destination = await save({
        title: 'Rhythm 백업 파일 저장',
        defaultPath: 'Rhythm-backup.rhythm-backup',
        filters: [{ name: 'Rhythm 백업', extensions: ['rhythm-backup'] }],
      });
    } catch (reason) {
      error = `${archiveError(reason)} 백업 저장 대화상자를 열지 못했습니다. 앱의 파일 접근 권한을 확인한 뒤 다시 시도해 주세요.`;
      return;
    }
    if (!destination) return;
    const id = startOperation();
    try {
      const result = await invoke<BackupPreview>('backup_create', { destination, operationId: id });
      notice = `백업을 만들었습니다. 공지 ${result.documents.toLocaleString('ko-KR')}건, 첨부 자료 ${result.resources.toLocaleString('ko-KR')}개를 저장했습니다.`;
    } catch (reason) { error = archiveError(reason); }
    finally { finishOperation(id); }
  }
  // Made in the cache, then saved where the person picks; the cache copy goes whatever they pick.
  async function createOnPhone() {
    if (picker?.available !== true) return;
    error = ''; notice = '';
    const id = startOperation();
    let made: BackupPreview;
    let path: string;
    try {
      path = await exportTarget(datedName('Rhythm', 'rhythm-backup'));
      made = await invoke<BackupPreview>('backup_create', { destination: path, operationId: id });
    } catch (reason) {
      error = archiveError(reason);
      finishOperation(id);
      return;
    }
    // The backup is whole; only where to keep it is left, and the picker has no cancel of ours.
    operationId = null;
    picking = true;
    try {
      const saved = await exportFile(path);
      notice = saved.saved
        ? `백업을 ${saved.name ? `‘${saved.name}’ 파일로 ` : ''}저장했습니다. 공지 ${made.documents.toLocaleString('ko-KR')}건, 첨부 자료 ${made.resources.toLocaleString('ko-KR')}개를 담았습니다.`
        : '저장할 곳을 고르지 않아 백업을 저장하지 않았습니다. 만든 파일은 지웠습니다.';
    } catch (reason) { error = archiveError(reason); }
    finally { picking = false; finishOperation(id); }
  }
  async function chooseBackup() {
    if (!desktop || busy || restoreAvailable !== true) return;
    if (phone) return chooseOnPhone();
    error = ''; notice = '';
    let source: string | string[] | null;
    try {
      source = await open({
        title: '복원할 Rhythm 백업 선택', multiple: false, directory: false,
        filters: [{ name: 'Rhythm 백업', extensions: ['rhythm-backup'] }],
      });
    } catch (reason) {
      error = `${archiveError(reason)} 백업 파일 선택 대화상자를 열지 못했습니다. 앱의 파일 접근 권한을 확인한 뒤 다시 시도해 주세요.`;
      return;
    }
    if (typeof source !== 'string') return;
    selected = source; preview = null;
    const id = startOperation();
    try { preview = await invoke<BackupPreview>('backup_inspect', { source, operationId: id }); }
    catch (reason) { selected = null; error = archiveError(reason); }
    finally { finishOperation(id); }
  }
  // Picked in Android's document picker and copied into the cache, then checked as on the desktop.
  async function chooseOnPhone() {
    if (picker?.available !== true) return;
    error = ''; notice = '';
    const id = startOperation();
    picking = true;
    let picked: FileImported | null;
    try { picked = await importBackup(); }
    catch (reason) { error = archiveError(reason); picking = false; finishOperation(id); return; }
    picking = false;
    if (!picked) { finishOperation(id); return; }
    selected = picked.path; selectedName = picked.name; selectedBytes = picked.bytes; preview = null;
    try { preview = await invoke<BackupPreview>('backup_inspect', { source: picked.path, operationId: id }); }
    catch (reason) { selected = null; selectedName = ''; error = archiveError(reason); }
    finally { finishOperation(id); }
  }
  async function restoreBackup() {
    if (!desktop || !selected || !preview || busy || restoreAvailable !== true) return;
    error = ''; notice = '';
    let confirmed: boolean;
    try {
      // The phone has no way back to the data a restore replaces, and removes it after a week (D74).
      confirmed = await confirmAction(phone
        ? '현재 Rhythm 자료 전체를 이 백업의 자료로 바꿉니다. 바꾸기 전 자료는 이 휴대폰에 7일 동안 남았다가 지워지고, 되돌리는 화면은 없습니다. 지금 자료가 필요하면 먼저 백업 파일을 만들어 두세요.\n\n복원하면 Rhythm이 종료됩니다. Rhythm을 직접 다시 열면 복원이 마무리됩니다.\n\n계속하시겠습니까?'
        : '현재 Rhythm 데이터 전체를 이 백업의 데이터로 바꿉니다. 현재 데이터는 지우지 않고 복구용으로 보관합니다.\n\n복원하면 Rhythm이 종료됩니다. Rhythm을 직접 다시 열면 복원이 마무리됩니다.\n\n계속하시겠습니까?', '복원하고 종료');
    } catch (reason) {
      error = `${archiveError(reason)} 확인 창을 열지 못해 복원을 시작하지 않았습니다.`;
      return;
    }
    if (!confirmed || busy) return;
    const id = startOperation();
    try {
      await invoke('backup_restore', { source: selected, confirmed: true, operationId: id });
      notice = '복원을 준비했습니다. Rhythm을 종료합니다. 다시 열면 복원이 마무리됩니다.';
    } catch (reason) { error = archiveError(reason); finishOperation(id); }
  }
</script>

<div id="data-backup" aria-busy={busy}>
  <div class="settings-group-title"><h3>백업 및 복원</h3><Hint label="백업 및 복원">{#if phone}설정, 보관한 공지와 첨부 자료, 계획을 암호화하지 않은 파일 하나에 담아 Android의 문서 창에서 고른 곳에 저장합니다. 안전한 곳에 직접 보관하세요. 저장한 로그인 정보는 담지 않습니다. 복원할 파일도 문서 창에서 고르면 앱으로 가져와 확인합니다. 복원하면 Rhythm이 종료되고, 다시 열면 복원이 마무리됩니다. 바꾸기 전 자료는 이 휴대폰에 7일 동안 남았다가 지워집니다.{:else}설정, 보관한 공지와 첨부 자료를 암호화하지 않은 파일 하나에 담습니다. 안전한 곳에 직접 보관하세요. AI 모델 파일은 포함하지 않습니다. 복원하면 현재 데이터는 지우지 않고 복구용으로 남겨 두며, Rhythm이 종료됩니다. 다시 열면 복원이 마무리되고, 파일이 없는 설치 모델은 다시 설치해야 합니다.{/if}</Hint></div>
  {#if !desktop}<p class="muted">백업과 복원은 데스크톱 앱에서 사용할 수 있습니다.</p>
  {:else}
    <div class="settings-group">
      {#if phone && picker && !picker.available}<div class="settings-row stacked"><span class="row-label">파일 주고받기<span class="row-detail" role="status" id="backup-picker">{picker.reason}</span></span></div>{/if}
      <div class="settings-row"><span class="row-label">백업 만들기</span><button class="button secondary small" disabled={busy || (phone && picker?.available !== true)} onclick={createBackup}>{busy ? '처리 중…' : '백업 파일 저장'}</button></div>
      <div class="settings-row"><span class="row-label">백업에서 복원{#if restoreAvailable === null}<span class="row-detail">복원 가능 여부를 확인하고 있습니다.</span>{:else if !restoreAvailable}<span class="row-detail" role="status">복원할 수 없습니다. {restoreReason}</span>{/if}</span>{#if restoreAvailable === false}<button class="text-button" onclick={checkRestoreSupport}>다시 확인</button>{/if}<button class="button secondary small" disabled={busy || restoreAvailable !== true || (phone && picker?.available !== true)} onclick={chooseBackup}>{busy ? '검사 중…' : '백업 파일 선택'}</button></div>
      {#if busy}
        {#if picking}<div class="settings-row"><span class="row-label"><span class="row-detail" role="status">Android 문서 창에서 고르고 있습니다…</span></span></div>
        {:else}<div class="settings-row"><span class="row-label"><span class="row-detail" role="status">{cancelling ? '취소 요청을 처리하고 임시 파일을 정리하고 있습니다…' : '작업 중…'}</span></span><button class="text-button" disabled={cancelling} onclick={cancelOperation}>{cancelling ? '취소 요청됨' : '작업 취소'}</button></div>{/if}
      {/if}
      {#if preview}
        <div class="settings-row stacked" aria-live="polite">
          <div class="row-label"><h4>복원할 백업 확인</h4>{#if phone && selectedName}<span class="row-detail backup-file">{selectedName} · {archiveSize(selectedBytes)}</span>{/if}<span class="row-detail">공지 {preview.documents.toLocaleString('ko-KR')}건 · 첨부 자료 {preview.resources.toLocaleString('ko-KR')}개 ({archiveSize(preview.resource_bytes)}) · {createdAt(preview.created_at)} · 형식 v{preview.format_version} · 스키마 {preview.database_schema}</span><span class="row-detail">{phone ? '' : '모델 가중치는 포함되지 않습니다. '}복원하면 Rhythm이 종료되고 자동으로 다시 열리지 않습니다. 직접 다시 열면 복원이 마무리됩니다.</span></div>
          <div class="popover-actions"><button class="button small" disabled={busy || restoreAvailable !== true} onclick={restoreBackup}>이 백업으로 복원</button><button class="text-button" disabled={busy} onclick={() => { selected = null; preview = null; selectedName = ''; }}>취소</button></div>
        </div>
      {/if}
      {#if phone && previous?.folders}
        <div class="settings-row" id="restore-previous">
          <span class="row-label">복원하기 전 자료<Hint label="복원하기 전 자료">마지막 복원이 바꾸기 전의 자료입니다. 휴대폰에서는 앱 폴더를 볼 수 없어, 복원하고 7일이 지난 뒤 앱을 열 때 Rhythm이 지웁니다. 되돌리는 화면은 없고, 그때까지 이 휴대폰에 남아 있습니다. 공간이 필요하면 지금 지울 수 있습니다.</Hint>
            <span class="row-detail">{archiveSize(previous.bytes)}{#if previous.restored_at}{' · '}{minute(previous.restored_at)}에 복원{/if}</span>
            {#if previous.removed_after}<span class="row-detail">7일 뒤 지워짐 · {minute(previous.removed_after)} 이후 앱을 열 때</span>{/if}</span>
          <button class="button secondary small" disabled={busy || removing} onclick={() => void removePrevious()}>{removing ? '지우는 중…' : '지금 지우기'}</button>
        </div>
      {:else if phone && previousError}
        <div class="settings-row"><span class="row-label">복원하기 전 자료<span class="row-detail" role="status">{previousError}</span></span><button class="text-button" onclick={() => void readPrevious()}>다시 확인</button></div>
      {/if}
    </div>
  {/if}
  {#if error}<p class="archive-error" role="alert">{error}</p>{/if}
  {#if notice}<p class="archive-feedback" role="status">{notice}</p>{/if}
</div>
