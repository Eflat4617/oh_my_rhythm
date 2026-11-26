<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import type { AiClassification, DocumentDetail, NoticeDate, SimilarNotice, SyncStatus, TodoPrefill } from './types';
  import { archiveDate, archiveError, archiveSize, noticeDateMark, noticeDateSpan, noticeDateTodo, resourceStatus } from './archive-format';
  import { clock } from './clock.svelte';
  import { confirmAction } from './confirm';
  import { nextNoticeDeadline, noticeOwnPlan, noticePlan, type PlanRequest } from './planner';
  import Icon from './Icon.svelte';
  import { fly } from './motion';
  import { isAndroid } from './platform';
  import { backLayer } from './back';
  import { saveResource, viewResource } from './phone-files';

  // `enabledSources` lists the sources whose extension is on: only those may download more files.
  // `oncalendar` is set only while the calendar extension is on, `onplan` (계획 세우기) while the planner is.
  let { id, initialRevisionId = null, enabledSources, ai, onclose, onchange, onopen, oncalendar, onplan }: {
    id: number; initialRevisionId?: number | null; enabledSources: string[]; ai: boolean; onclose: () => void; onchange: () => void; onopen: (id: number) => void;
    oncalendar?: (prefill: TodoPrefill) => void;
    onplan?: (request: PlanRequest) => void;
  } = $props();
  let detail = $state<DocumentDetail | null>(null);
  let enabled = $derived(detail !== null && enabledSources.includes(detail.item.source_id));
  let classification = $state<AiClassification | null>(null);
  let similar = $state<SimilarNotice[]>([]);
  // Found in the latest text, so they are shown only while that version is open.
  let dates = $state<NoticeDate[]>([]);
  let latest = $derived(detail !== null && detail.revision_id === detail.revisions[0]?.id);
  let loading = $state(true);
  let busy = $state(false);
  let resourceBusy = $state(false);
  // A feed notice holds only the feed's excerpt until its body is fetched from
  // the school; the excerpt stays readable meanwhile and after a failure.
  let bodyBusy = $state(false);
  let bodyError = $state('');
  let bodyRevised = $state(false);
  let bodyRequested = false;
  // Its images and attachments follow once the body is here.
  let filesBusy = $state(false);
  let filesError = $state('');
  let filesRequested = false;
  let localResourceErrors = $state<Record<number, string>>({});
  let error = $state('');
  let feedback = $state('');
  let documentFeedback = $state<string | null>(null);
  let safeHtml = $state('');
  let selectedRevision = $state<number | null>(null);
  let heading = $state<HTMLHeadingElement>();
  let generation = 0;
  let disposed = false;
  let feedbackGeneration = 0;
  let feedbackWriteGeneration = 0;
  let busyGeneration = 0;
  let pendingFeedbackDocumentId: number | null = null;
  // On the phone (PHASE6-PLAN §2.1, §2.6) the reader is a layer over the list that the back button
  // closes, and an attachment opens in an app the person picks or is saved where they pick, through
  // Android's document picker (DECISIONS D73); one the backend will not open (an installer or a
  // format that runs) keeps only 저장. The desktop reveals the file in its folder as before.
  const phone = isAndroid;
  let refused = $state<Record<number, string>>({});
  let fileNotes = $state<Record<number, { text: string; alert: boolean }>>({});
  let fileBusy = $state(false);

  onMount(() => {
    void load(initialRevisionId, true);
    // Similar notices come from the latest revision's stored vector, so they
    // do not change with the selected revision and are optional.
    void invoke<SimilarNotice[]>('ai_similar_notices', { documentId: id })
      .then((value) => { if (!disposed) similar = value; })
      .catch(() => {});
    void loadDates();
    const key = (event: KeyboardEvent) => {
      if (event.key === 'Escape' && !(event.target instanceof HTMLSelectElement)) onclose();
    };
    window.addEventListener('keydown', key);
    const unlayer = phone ? backLayer(onclose) : null;
    let polling = false;
    const timer = window.setInterval(() => {
      // One status read at a time, so a slow answer cannot trigger the reload twice.
      if (!resourceBusy || polling) return;
      polling = true;
      void invoke<SyncStatus>('archive_status').then(async (status) => {
        if (!status.running && !disposed && resourceBusy) {
          resourceBusy = false;
          feedback = archiveError(status.message);
          await load(detail?.revision_id ?? null);
          // A downloaded PDF can become the body and bring dates with it.
          void loadDates();
          onchange();
        }
      }).catch((reason) => { if (!disposed) { error = archiveError(reason); resourceBusy = false; } }).finally(() => { polling = false; });
    }, 1000);
    return () => {
      disposed = true;
      generation++;
      feedbackGeneration++;
      feedbackWriteGeneration++;
      busyGeneration++;
      pendingFeedbackDocumentId = null;
      window.removeEventListener('keydown', key);
      unlayer?.();
      window.clearInterval(timer);
    };
  });

  async function loadDates() {
    try {
      const value = await invoke<NoticeDate[]>('notice_dates', { documentId: id });
      if (!disposed) dates = value;
    } catch {
      // Dates are a supplement; the body stays readable without them.
      if (!disposed) dates = [];
    }
  }

  // `refresh` rereads the open revision in place, keeping it on screen and focus where it is.
  async function load(revisionId: number | null, markRead = false, refresh = false) {
    const request = ++generation;
    const documentId = id;
    const feedbackRequest = ++feedbackGeneration;
    const writeGeneration = feedbackWriteGeneration;
    const feedbackWritePending = pendingFeedbackDocumentId === documentId;
    if (!refresh) {
      loading = true;
      detail = null;
      classification = null;
      safeHtml = '';
    }
    error = '';
    try {
      const result = await invoke<DocumentDetail>('archive_document', { id: documentId, revisionId });
      if (disposed || request !== generation || documentId !== id) return;
      // Classification is independent of the body; render the article first and
      // let the label fill in without delaying reading.
      void invoke<AiClassification | null>('ai_classification', { documentId, revisionId: result.revision_id })
        .then((value) => {
          if (!disposed && request === generation && documentId === id) classification = value;
        })
        .catch(() => {});
      const rendered = await localHtml(result, request);
      if (disposed || request !== generation || documentId !== id) return;
      detail = result;
      selectedRevision = result.revision_id;
      safeHtml = rendered.html;
      localResourceErrors = rendered.errors;
      if (!refresh) {
        await tick();
        heading?.focus({ preventScroll: true });
      }
      if (result.summary_only && result.revision_id === result.revisions[0]?.id && !result.removed
        && enabledSources.includes(result.item.source_id) && !bodyRequested) {
        bodyRequested = true;
        void fetchBody();
      }
      if (!result.summary_only && result.revision_id === result.revisions[0]?.id && !result.removed
        && enabledSources.includes(result.item.source_id) && !filesRequested
        && result.resources.some((resource) => resource.status === 'pending')) {
        filesRequested = true;
        void fetchFiles();
      }
      // A failed preference/state write must never make readable archival text
      // unavailable (for example when the disk is full or becomes read-only).
      if (markRead && !result.item.is_read) {
        const busyRequest = ++busyGeneration;
        busy = true;
        try {
          await invoke('archive_state', { id: documentId, isRead: true, saved: null });
          // A user can return before this write completes. Refresh the parent
          // even then so an unread-only list cannot retain the just-read row.
          onchange();
          if (disposed || request !== generation || documentId !== id) return;
          detail.item.is_read = true;
        } catch (reason) {
          if (!disposed && request === generation && documentId === id) error = archiveError(reason);
        } finally { if (!disposed && busyRequest === busyGeneration) busy = false; }
      }
    } catch (reason) { if (!disposed && request === generation && documentId === id) error = archiveError(reason); }
    if (!feedbackWritePending) {
      try {
        const savedFeedback = await invoke<string | null>('personalization_get_feedback', { documentId });
        if (!disposed && request === generation && documentId === id
          && feedbackRequest === feedbackGeneration && writeGeneration === feedbackWriteGeneration) {
          documentFeedback = savedFeedback;
        }
      } catch { /* Feedback controls remain usable if a read fails. */ }
    }
    if (!disposed && request === generation) loading = false;
  }

  async function fetchBody() {
    if (bodyBusy) return;
    const documentId = id;
    bodyBusy = true;
    bodyError = '';
    try {
      const revised = await invoke<boolean>('archive_fetch_body', { id: documentId });
      if (disposed || documentId !== id) return;
      bodyRevised = revised;
      // Filled in place, so the open revision now holds the body.
      await load(detail?.revision_id ?? null, false, true);
      void loadDates();
      onchange();
    } catch (reason) {
      if (!disposed && documentId === id) bodyError = archiveError(reason);
    } finally { if (!disposed) bodyBusy = false; }
  }

  async function fetchFiles() {
    const documentId = id;
    filesBusy = true;
    filesError = '';
    try {
      await invoke('archive_fetch_resources', { id: documentId });
      if (disposed || documentId !== id) return;
      await load(detail?.revision_id ?? null, false, true);
      onchange();
    } catch (reason) {
      if (!disposed && documentId === id) {
        filesError = archiveError(reason);
        // Files finished before the failure are stored; show their state.
        await load(detail?.revision_id ?? null, false, true);
      }
    } finally { if (!disposed) filesBusy = false; }
  }

  async function localHtml(document: DocumentDetail, request: number): Promise<{ html: string; errors: Record<number, string> }> {
    // A reload alone does not verify an attachment. Keep observed failures until
    // its local bytes are successfully read or explicitly revealed again.
    const errors = Object.fromEntries(document.resources
      .filter((resource) => localResourceErrors[resource.id])
      .map((resource) => [resource.id, localResourceErrors[resource.id]]));
    const images = new Map<number, Promise<string>>();
    const parsed = new DOMParser().parseFromString(document.body_html, 'text/html');
    const output = window.document.createElement('div');
    const allowed = new Set(['p', 'div', 'span', 'br', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'ul', 'ol', 'li', 'table',
      'thead', 'tbody', 'tfoot', 'tr', 'td', 'th', 'caption', 'strong', 'b', 'em', 'i', 'u', 's', 'sub', 'sup', 'blockquote', 'pre', 'code', 'hr', 'a', 'img']);
    const blocked = new Set(['script', 'style', 'iframe', 'object', 'embed', 'svg', 'math', 'form', 'input', 'button', 'link', 'meta']);
    async function copy(node: Node, parent: HTMLElement) {
      if (disposed || request !== generation) return;
      if (node.nodeType === Node.TEXT_NODE) { parent.append(window.document.createTextNode(node.textContent ?? '')); return; }
      if (!(node instanceof Element)) return;
      const tag = node.tagName.toLowerCase();
      if (blocked.has(tag)) return;
      if (!allowed.has(tag)) { for (const child of [...node.childNodes]) await copy(child, parent); return; }
      if (tag === 'img') {
        const url = node.getAttribute('data-resource-url');
        // v0.2.0 could retain only the attachment role for a URL also used inline.
        // The backend independently validates raster bytes, so these archives are
        // safe to hydrate without rewriting any stored resource metadata.
        const resource = document.resources.find((item) => item.kind === 'image' && item.url === url)
          ?? document.resources.find((item) => item.url === url);
        if (resource?.status === 'downloaded') {
          try {
            let imageData = images.get(resource.id);
            if (!imageData) {
              imageData = invoke<string>('archive_resource_image', { id: resource.id });
              images.set(resource.id, imageData);
            }
            const data = await imageData;
            if (disposed || request !== generation) return;
            if (/^data:image\/(?:png|jpeg|gif|webp);base64,[A-Za-z0-9+/=]+$/.test(data)) {
              const image = window.document.createElement('img');
              image.src = data;
              const alt = node.hasAttribute('alt') ? node.getAttribute('alt') ?? '' : resource.filename || '공지 이미지';
              image.alt = alt;
              image.loading = 'lazy';
              parent.append(image);
              delete errors[resource.id];
              return;
            }
            errors[resource.id] = '로컬 이미지 형식을 확인하지 못했습니다. 다시 내려받아 주세요.';
          } catch (reason) {
            errors[resource.id] = archiveError(reason);
          }
        }
        const placeholder = window.document.createElement('p');
        placeholder.className = 'reader-missing-image';
        placeholder.textContent = `[이미지: ${node.getAttribute('alt') || resource?.filename || '로컬 파일 없음'} · 첨부 자료에서 상태 확인]`;
        parent.append(placeholder);
        return;
      }
      const element = window.document.createElement(tag);
      if (tag === 'a') {
        try {
          const url = new URL(node.getAttribute('href') ?? '');
          if (['https:', 'http:'].includes(url.protocol) && !url.username && !url.password) {
            element.setAttribute('href', '#');
            element.dataset.externalUrl = url.href;
            element.setAttribute('title', `외부 링크: ${url.hostname}`);
          }
        } catch { /* Unsafe or unresolved links remain plain text. */ }
      }
      if (tag === 'td' || tag === 'th') {
        for (const attribute of ['colspan', 'rowspan']) {
          const value = node.getAttribute(attribute);
          if (value && /^\d{1,2}$/.test(value) && Number(value) > 0) element.setAttribute(attribute, value);
        }
      }
      for (const child of [...node.childNodes]) await copy(child, element);
      if (element.dataset.externalUrl) element.append(window.document.createTextNode(' ↗'));
      parent.append(element);
    }
    for (const node of [...parsed.body.childNodes]) await copy(node, output);
    return { html: output.innerHTML, errors };
  }

  function scrollBody(event: KeyboardEvent) {
    if (event.target !== event.currentTarget || event.altKey || event.ctrlKey || event.metaKey) return;
    if (event.key === 'ArrowLeft' || event.key === 'ArrowRight') {
      const node = event.currentTarget as HTMLElement;
      if (node.scrollWidth > node.clientWidth) {
        event.preventDefault();
        node.scrollBy({ left: event.key === 'ArrowRight' ? 80 : -80, behavior: 'instant' });
      }
    }
  }

  function explicitLinks(node: HTMLElement) {
    const click = (event: MouseEvent) => {
      const link = event.target instanceof Element ? event.target.closest<HTMLAnchorElement>('a[data-external-url]') : null;
      if (!link) return;
      event.preventDefault();
      void external(link.dataset.externalUrl!);
    };
    node.addEventListener('click', click);
    return { destroy() { node.removeEventListener('click', click); } };
  }

  async function external(url: string) {
    try { await invoke('archive_open_original', { url }); }
    catch (reason) { error = archiveError(reason); }
  }

  async function updateState(field: 'is_read' | 'saved') {
    if (!detail || busy) return;
    const request = ++busyGeneration;
    const documentId = id;
    busy = true;
    error = '';
    try {
      const value = !detail.item[field];
      await invoke('archive_state', { id: documentId, isRead: field === 'is_read' ? value : null, saved: field === 'saved' ? value : null });
      onchange();
      if (disposed || request !== busyGeneration || documentId !== id || !detail) return;
      detail.item[field] = value;
      feedback = field === 'saved' ? value ? '보관함에 저장했습니다.' : '보관함에서 해제했습니다.' : value ? '읽음으로 표시했습니다.' : '읽지 않음으로 표시했습니다.';
    } catch (reason) {
      if (!disposed && request === busyGeneration && documentId === id) error = archiveError(reason);
    } finally { if (!disposed && request === busyGeneration) busy = false; }
  }
  // 휴지통 keeps the content, so moving there needs no confirmation; deleting permanently does.
  async function moveToTrash(trash: boolean) {
    if (!detail || busy) return;
    const request = ++busyGeneration;
    busy = true;
    error = '';
    try {
      await invoke(trash ? 'archive_trash' : 'archive_restore', { ids: [id] });
      onchange();
      if (disposed || request !== busyGeneration || !detail) return;
      detail.item.trashed = trash;
      feedback = trash ? '휴지통으로 옮겼습니다. 휴지통에서 언제든 복원할 수 있습니다.' : '휴지통에서 복원했습니다.';
    } catch (reason) {
      if (!disposed && request === busyGeneration) error = archiveError(reason);
    } finally { if (!disposed && request === busyGeneration) busy = false; }
  }
  async function deletePermanently() {
    if (!detail || busy) return;
    let confirmed = false;
    try {
      confirmed = await confirmAction('이 공지를 영구 삭제할까요? 본문, 첨부 자료, AI 결과가 이 기기에서 지워지고, 학교 사이트에 남아 있어도 다시 가져오지 않습니다.', '영구 삭제');
    } catch (reason) { error = archiveError(reason); return; }
    if (!confirmed || disposed) return;
    const request = ++busyGeneration;
    busy = true;
    error = '';
    try {
      await invoke('archive_purge', { ids: [id] });
      if (disposed) return;
      onclose();
    } catch (reason) {
      if (!disposed && request === busyGeneration) error = archiveError(reason);
    } finally { if (!disposed && request === busyGeneration) busy = false; }
  }
  async function setDocumentFeedback(value: string | null) {
    if (busy) return;
    const request = ++feedbackWriteGeneration;
    const documentId = id;
    const busyRequest = ++busyGeneration;
    pendingFeedbackDocumentId = documentId;
    busy = true; error = ''; feedback = '';
    try {
      const savedFeedback = await invoke<string | null>('personalization_set_feedback', { documentId, feedback: value });
      onchange();
      if (disposed || request !== feedbackWriteGeneration || documentId !== id) return;
      documentFeedback = savedFeedback;
      feedback = documentFeedback ? '피드백을 저장했습니다. 언제든 취소하거나 바꿀 수 있습니다.' : '피드백을 취소했습니다.';
    } catch (reason) {
      if (!disposed && request === feedbackWriteGeneration && documentId === id) error = archiveError(reason);
    } finally {
      if (request === feedbackWriteGeneration && pendingFeedbackDocumentId === documentId) pendingFeedbackDocumentId = null;
      if (!disposed && busyRequest === busyGeneration) busy = false;
    }
  }

  async function retry(resourceId: number) {
    if (!enabled || resourceBusy || filesBusy) return;
    error = '';
    try {
      const result = await invoke<SyncStatus>('archive_retry_resource', { id: resourceId });
      resourceBusy = result.running;
      feedback = result.message;
      if (!result.running) await load(detail?.revision_id ?? null);
    } catch (reason) { error = archiveError(reason); }
  }

  async function view(resourceId: number) {
    if (fileBusy) return;
    fileBusy = true;
    fileNotes = { ...fileNotes, [resourceId]: { text: '', alert: false } };
    try {
      await viewResource(resourceId);
    } catch (reason) {
      const message = archiveError(reason);
      // An installer or a format that runs is refused for good; anything else can be tried again.
      if (/설치 파일이나 실행되는 형식/.test(message)) refused = { ...refused, [resourceId]: message };
      else fileNotes = { ...fileNotes, [resourceId]: { text: message, alert: true } };
    } finally { if (!disposed) fileBusy = false; }
  }

  async function keep(resourceId: number) {
    if (fileBusy) return;
    fileBusy = true;
    fileNotes = { ...fileNotes, [resourceId]: { text: '', alert: false } };
    try {
      const saved = await saveResource(resourceId);
      fileNotes = { ...fileNotes, [resourceId]: { alert: false, text: saved.saved
        ? `${saved.name ? `‘${saved.name}’ 파일로 ` : ''}저장했습니다.` : '저장할 곳을 고르지 않아 저장하지 않았습니다.' } };
    } catch (reason) {
      fileNotes = { ...fileNotes, [resourceId]: { text: archiveError(reason), alert: true } };
    } finally { if (!disposed) fileBusy = false; }
  }

  async function reveal(resourceId: number) {
    try {
      await invoke('archive_reveal_resource', { id: resourceId });
      const remaining = { ...localResourceErrors };
      delete remaining[resourceId];
      localResourceErrors = remaining;
    } catch (reason) {
      localResourceErrors = { ...localResourceErrors, [resourceId]: archiveError(reason) };
    }
  }
</script>

<section class="archive-reader" aria-label="보관된 공지 읽기" aria-busy={loading} in:fly={{ y: 4 }}>
  {#if phone}<button class="text-button reader-back" onclick={onclose}><Icon name="back" size={20} />목록으로 돌아가기</button>
  {:else}<button class="text-button reader-back" onclick={onclose}>← 목록으로 돌아가기 <span class="muted">Esc</span></button>{/if}
  {#if error}<p class="archive-error" role="alert">{error}</p>{/if}
  <p class="archive-feedback" role="status">{feedback}</p>
  {#if loading}<p class="loading" role="status">로컬 공지를 불러오는 중입니다…</p>{/if}
  {#if detail}
    <header class="reader-header">
      <span class="section-kicker">{detail.item.source_name}</span>
      <h2 bind:this={heading} tabindex="-1">{detail.item.title}</h2>
      {#if detail.item.trashed}
        <div class="reader-trash" role="note">
          <span>휴지통에 있는 공지입니다. 목록, 검색, 추천과 알림에 나타나지 않습니다.</span>
          <button class="button secondary small" disabled={busy} onclick={() => void moveToTrash(false)}>복원</button>
          <button class="button secondary small danger" disabled={busy} onclick={() => void deletePermanently()}>영구 삭제</button>
        </div>
      {/if}
      {#if detail.removed}
        <div class="reader-trash" role="note"><span><strong>원문 삭제됨</strong> · 학교 사이트에서 삭제된 공지입니다. 저장해 둔 내용은 이 기기에 남아 있습니다.</span></div>
      {/if}
      {#if bodyRevised}
        <div class="reader-trash" role="note"><span><strong>원문이 수정됨</strong> · 학교 사이트의 본문이 받아 둔 공지 요약과 달라, 학교 사이트의 현재 본문을 보관했습니다.</span></div>
      {/if}
      <div class="notice-meta"><time datetime={detail.item.published_at}>{archiveDate(detail.item.published_at)}</time>{#if detail.item.author}<span>{detail.item.author}</span>{/if}{#if detail.item.category}<span>{detail.item.category}</span>{/if}{#if ai && classification}<span class="ai-tag">분류 · {classification.category}{classification.low_confidence ? ' · 확신 낮음' : ''}</span>{/if}</div>
      <div class="reader-actions">
        <button class="button secondary small" disabled={busy} onclick={() => updateState('is_read')}>{detail.item.is_read ? '읽지 않음으로 표시' : '읽음으로 표시'}</button>
        <button class="button secondary small" disabled={busy} onclick={() => updateState('saved')}><Icon name="bookmark" size={16} />{detail.item.saved ? '저장 해제' : '보관함에 저장'}</button>
        <button class="text-button" onclick={() => external(detail!.canonical_url)}>학교 원문 열기 ↗</button>
        {#if !detail.item.trashed}<button class="text-button" disabled={busy} onclick={() => void moveToTrash(true)}><Icon name="trash" size={16} />휴지통으로 이동</button>{/if}
        <!-- Due at the nearest deadline still ahead, as the 계획 세우기 of a date row would be. -->
        {#if onplan && !detail.item.trashed}<button class="text-button" aria-label="이 공지로 계획 세우기" onclick={() => onplan(noticeOwnPlan(detail!.item, latest ? nextNoticeDeadline(dates, Date.now()) : null))}>계획 세우기</button>{/if}
      </div>
      <div class="reader-actions" role="group" aria-label="관심 피드백">
        <span>이 공지가 도움이 되었나요?</span>
        <button class="button secondary small" aria-pressed={documentFeedback === 'interested'} disabled={busy} onclick={() => void setDocumentFeedback(documentFeedback === 'interested' ? null : 'interested')}>관심 있어요</button>
        <button class="button secondary small" aria-pressed={documentFeedback === 'not_interested'} disabled={busy} onclick={() => void setDocumentFeedback(documentFeedback === 'not_interested' ? null : 'not_interested')}>관심 없어요</button>
        {#if documentFeedback}<button class="text-button" disabled={busy} onclick={() => void setDocumentFeedback(null)}>피드백 취소</button>{/if}
      </div>
      <p class="archive-local-status">{#if detail.summary_only}
        아직 공지 요약만 있습니다. 본문은 학교 사이트에서 가져와 이 기기에 보관합니다.
      {:else if detail.body_html === '' && detail.body_text === ''}
        본문은 지원되지 않아 로컬에 보관되지 않았습니다.{#if detail.resources.length} {detail.resources.some((item) => localResourceErrors[item.id]) ? '일부 로컬 자료가 없거나 손상되었을 수 있습니다. 아래에서 확인하거나 다시 내려받아 주세요.' : detail.resources.every((item) => item.status === 'downloaded') ? '연결된 자료도 모두 저장되어 있습니다.' : '일부 자료는 로컬에 없습니다. 아래에서 상태를 확인하세요.'}{/if}
      {:else}
        본문은 로컬에 보관되어 있습니다. {detail.resources.some((item) => localResourceErrors[item.id]) ? '일부 로컬 자료가 없거나 손상되었을 수 있습니다. 아래에서 확인하거나 다시 내려받아 주세요.' : detail.resources.every((item) => item.status === 'downloaded') ? '연결된 자료도 모두 저장되어 있습니다.' : '일부 자료는 로컬에 없습니다. 아래에서 상태를 확인하세요.'}
      {/if}</p>
      {#if detail.revisions.length > 1}
        <label class="revision-label">보관 이력
          <select bind:value={selectedRevision} onchange={() => { if (selectedRevision !== null) void load(selectedRevision); }} disabled={loading}>
            {#each detail.revisions as revision, index}<option value={revision.id}>{archiveDate(revision.collected_at, clock.format)} · 버전 {detail.revisions.length - index}</option>{/each}
          </select>
        </label>
      {/if}
    </header>
    {#if detail.summary_only}
      <section class="reader-summary" aria-label="공지 요약">
        {#if detail.body_text}<p class="reader-plain"><strong>요약</strong> · {detail.body_text}</p>{/if}
        {#if bodyBusy}<p class="loading" role="status">학교 사이트에서 본문을 가져오는 중입니다…</p>
        {:else if bodyError}
          <p class="archive-error" role="alert">본문을 가져오지 못했습니다. {bodyError}</p>
          <button class="button secondary small" onclick={() => void fetchBody()}>다시 시도</button>
        {:else if !latest}<p class="footnote">이 버전은 공지 요약만 보관되어 있습니다.</p>
        {:else if detail.removed}<p class="footnote">학교 사이트에서 삭제되어 본문을 가져올 수 없습니다.</p>
        {:else if !enabled}<p class="footnote">본문을 받으려면 설정 → 확장 기능에서 이 공지의 정보원을 켜 주세요.</p>{/if}
      </section>
    {:else if detail.body_html === '' && detail.body_text === ''}
      <p class="reader-plain" role="status"><strong>본문 미지원</strong> · 이 공지의 본문은 로컬에 보관되지 않았습니다. 학교 원문을 열어 확인해 주세요.</p>
    {:else}
      <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions (Wide document tables need an explicitly focusable keyboard scroll region.) -->
      <div class="reader-body" role="region" tabindex="0" aria-label="공지 본문 · 넓은 표는 좌우로 이동할 수 있습니다" onkeydown={scrollBody} use:explicitLinks>{@html safeHtml}</div>
      {#if !safeHtml && !loading}<div class="reader-plain">{detail.body_text}</div>{/if}
    {/if}
    {#if detail.resources.length}
      <section class="reader-resources" aria-labelledby="resource-heading">
        <h3 id="resource-heading">첨부 자료 및 이미지 <span class="muted">{detail.resources.length}</span></h3>
        <p class="footnote">{phone ? '열기는 Android에서 고른 앱으로 파일을 보여 주고, 저장은 고른 곳에 사본을 만듭니다. 설치 파일이나 실행되는 형식은 열지 않고 저장만 합니다.' : '저장된 파일은 폴더에서 직접 확인할 수 있습니다.'} 파일은 자동으로 실행되지 않습니다.</p>
        {#if filesBusy}<p class="loading" role="status">{detail.resources.some((resource) => resource.status !== 'downloaded' && resource.sha256) ? '서버에서 이미지와 첨부 파일을 받는 중입니다…' : '학교 사이트에서 이미지와 첨부 파일을 내려받는 중입니다…'}</p>
        {:else if filesError}<p class="archive-error" role="alert">자료를 내려받지 못했습니다. {filesError}</p>{/if}
        {#each detail.resources as resource (resource.id)}
          <div class="resource-row">
            <div><strong>{resource.filename || (resource.kind === 'image' ? '본문 이미지' : '첨부 파일')}</strong><p>{localResourceErrors[resource.id] ? '로컬 자료 확인 필요' : resourceStatus(resource.status)} · {archiveSize(resource.bytes)}{#if resource.mime} · {resource.mime}{/if}</p>{#if localResourceErrors[resource.id]}<p class="archive-error" role="alert">{localResourceErrors[resource.id]}</p>{:else if resource.error}<p class="archive-error">{resource.error}</p>{/if}{#if resource.sha256}<details><summary>무결성 정보</summary><code>SHA-256 {resource.sha256}</code></details>{/if}{#if phone && refused[resource.id]}<p class="archive-error" role="alert">{refused[resource.id]}</p>{/if}{#if phone && fileNotes[resource.id]?.text}<p class={fileNotes[resource.id].alert ? 'archive-error' : 'archive-feedback'} role={fileNotes[resource.id].alert ? 'alert' : 'status'}>{fileNotes[resource.id].text}</p>{/if}</div>
            {#if resource.status === 'downloaded' && phone}
              <span class="resource-actions">
                {#if !refused[resource.id]}<button class="text-button" disabled={fileBusy} aria-label={`${resource.filename || '첨부 자료'} 열기`} onclick={() => void view(resource.id)}>열기</button>{/if}
                <button class="text-button" disabled={fileBusy} aria-label={`${resource.filename || '첨부 자료'} 저장`} onclick={() => void keep(resource.id)}>저장</button>
              </span>
            {:else if resource.status === 'downloaded'}<button class="text-button" onclick={() => reveal(resource.id)}>{localResourceErrors[resource.id] ? '로컬 파일 다시 확인' : '저장 폴더에서 보기'}</button>{/if}
            <button class="text-button" disabled={!enabled || resourceBusy || filesBusy} aria-label={`${resource.filename || '첨부 자료'} 다시 내려받기`} onclick={() => retry(resource.id)}>{resourceBusy ? '자료 다운로드 중…' : '다시 내려받기'}</button>
          </div>
        {/each}
        {#if !enabled}<p class="footnote">자료를 추가로 받으려면 설정 → 확장 기능에서 이 공지의 정보원을 켜 주세요.</p>{/if}
      </section>
    {/if}
    {#if latest && dates.length}
      <section class="reader-resources" aria-labelledby="dates-heading">
        <h3 id="dates-heading">공지 속 날짜 <span class="muted">{dates.length}</span></h3>
        <p class="footnote">본문에서 날짜 표기를 그대로 찾았습니다. 연도가 없으면 게시일로 정하므로, 원문에서 날짜와 의미를 확인하세요.</p>
        {#each dates as date (date.ordinal)}
          <div class="resource-row">
            <div><strong><span class="ai-mark notice-mark">{noticeDateMark(date, clock.format)}</span> {date.label || date.title}</strong><p>{date.end_day ? noticeDateSpan(date, clock.format) : archiveDate(date.day)}</p></div>
            {#if oncalendar}<button class="text-button" aria-label={`${date.label || date.title} 할 일로 추가`} onclick={() => oncalendar(noticeDateTodo(date))}>할 일로 추가</button>{/if}
            {#if onplan}<button class="text-button" aria-label={`${date.label || date.title} 계획 세우기`} onclick={() => onplan(noticePlan(detail!.item, date))}>계획 세우기</button>{/if}
          </div>
        {/each}
      </section>
    {/if}
    {#if ai && similar.length}
      <section class="reader-resources" aria-labelledby="similar-heading">
        <h3 id="similar-heading">비슷한 공지 <span class="muted">{similar.length}</span></h3>
        <p class="footnote">분류용으로 저장한 임베딩을 최근 공지와 비교했습니다. 제목과 본문의 날짜·시간·숫자가 모두 같을 때만 같은 공지로 표시합니다.</p>
        {#each similar as notice (notice.document_id)}
          <div class="resource-row">
            <div><strong>{notice.title}</strong><p>{notice.source_name} · {archiveDate(notice.published_at)}{#if notice.duplicate} · <span class="ai-tag">같은 공지</span>{/if}</p></div>
            <button class="text-button" aria-label={`${notice.title} 읽기`} onclick={() => onopen(notice.document_id)}>읽기</button>
          </div>
        {/each}
      </section>
    {/if}
    <footer class="reader-archive-meta"><span>처음 수집: {archiveDate(detail.item.collected_at, clock.format)}</span><span>이 버전 보관: {archiveDate(detail.revisions.find((revision) => revision.id === detail?.revision_id)?.collected_at ?? null, clock.format)}</span></footer>
  {/if}
</section>

<style>
  /* The phone (PHASE6-PLAN §2.1–2.2): the way back stays at the top while the notice scrolls, text two
     steps up and every control a thumb's size. A wide table scrolls sideways inside the body. */
  :global(:root[data-form=phone]) .reader-back { position: sticky; top: var(--safe-top); z-index: 2; display: flex; align-items: center; gap: 4px; width: calc(100% + 2 * var(--gutter)); min-height: 48px; margin: -8px calc(-1 * var(--gutter)) 4px; padding: 0 var(--gutter); background: var(--bg); border-bottom: 1px solid var(--line); }
  :global(:root[data-form=phone]) .reader-header { margin: 8px 0 22px; padding-bottom: 20px; }
  :global(:root[data-form=phone]) .reader-header h2 { font-size: 22px; letter-spacing: -.03em; line-height: 1.5; }
  :global(:root[data-form=phone]) .reader-header .section-kicker { font-size: 13px; }
  :global(:root[data-form=phone]) .notice-meta { font-size: 13px; gap: 2px 10px; }
  :global(:root[data-form=phone]) .ai-tag { font-size: 13px; }
  :global(:root[data-form=phone]) .reader-actions { gap: 8px; margin: 18px 0 14px; font-size: 15px; }
  :global(:root[data-form=phone]) .reader-actions :is(.button, .text-button) { min-height: 44px; }
  :global(:root[data-form=phone]) .reader-actions .text-button { display: inline-flex; align-items: center; gap: 4px; min-width: 44px; padding-inline: 4px; }
  :global(:root[data-form=phone]) .reader-trash { font-size: 14px; }
  :global(:root[data-form=phone]) .reader-trash .button { min-height: 44px; }
  :global(:root[data-form=phone]) .archive-local-status { font-size: 13px; line-height: 1.7; }
  /* A cell keeps its Korean words whole and a readable width; the table scrolls inside the body. */
  :global(:root[data-form=phone]) .reader-body :global(:is(td, th)) { min-width: 7em; word-break: keep-all; overflow-wrap: break-word; }
  :global(:root[data-form=phone]) .revision-label { font-size: 13px; }
  :global(:root[data-form=phone]) .revision-label select { min-height: 44px; font-size: 15px; }
  :global(:root[data-form=phone]) .reader-summary :is(.button, .text-button) { min-height: 44px; }
  :global(:root[data-form=phone]) .reader-resources { margin-top: 32px; padding-top: 20px; }
  :global(:root[data-form=phone]) .reader-resources h3 { font-size: 17px; }
  :global(:root[data-form=phone]) .reader-resources h3 .muted { font-size: 15px; }
  :global(:root[data-form=phone]) .reader-resources .ai-mark { font-size: 13px; }
  :global(:root[data-form=phone]) .reader-resources .footnote { font-size: 13px; }
  :global(:root[data-form=phone]) .resource-row { flex-direction: column; gap: 4px; padding: 14px 0; }
  :global(:root[data-form=phone]) .resource-row strong { font-size: 15px; }
  :global(:root[data-form=phone]) .resource-row :is(p, details, code) { font-size: 13px; }
  :global(:root[data-form=phone]) .resource-row summary { display: flex; align-items: center; min-height: 44px; }
  :global(:root[data-form=phone]) .resource-row .text-button { min-width: 44px; min-height: 44px; padding-inline: 8px; }
  :global(:root[data-form=phone]) .resource-actions .text-button:first-child { margin-left: -8px; }
  :global(:root[data-form=phone]) .resource-actions { display: flex; flex-wrap: wrap; gap: 0 16px; }
  :global(:root[data-form=phone]) .reader-archive-meta { font-size: 13px; }
</style>
