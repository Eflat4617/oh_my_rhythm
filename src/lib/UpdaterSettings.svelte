<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { listen } from '@tauri-apps/api/event';
  import { confirmAction } from './confirm';
  import { isAndroid, isLinux, isWindows } from './platform';
  import Hint from './Hint.svelte';
  import type { AutoUpdateCheck, PlatformCapabilities, UpdateInfo } from './types';

  type Progress = { phase: 'downloading' | 'verifying' | 'installing' | 'staged' | 'restarting'; version?: string; downloaded?: number; total?: number | null };
  let { desktop }: { desktop: boolean } = $props();
  // null until the build reports whether a trusted update key is embedded.
  let configured = $state<boolean | null>(null);
  let checked = $state(false);
  let checking = $state(false);
  let installing = $state(false);
  let error = $state('');
  let progress = $state<Progress | null>(null);
  let autoCheck = $state<boolean | null>(null);
  let savingAutoCheck = $state(false);
  // The phone has no updater (PHASE6-PLAN §2.3, DECISIONS D62): a new APK is installed by hand, so
  // the pane gives the platform's reason and the steps instead.
  const phone = isAndroid;
  // Linux is a personal install with no in-app update either (DECISIONS D82): a new .deb goes over the
  // installed one, so the pane gives the platform's reason and those steps.
  const linux = isLinux;
  let platformReason = $state('');

  $effect(() => {
    if (!desktop || !(phone || linux)) return;
    void invoke<PlatformCapabilities>('platform_capabilities').then((value) => { platformReason = value.updater.reason ?? ''; }).catch(() => {});
  });

  $effect(() => {
    if (!desktop || phone || linux) return;
    void invoke<boolean>('updater_configured').then((value) => { configured = value; }).catch(() => { configured = false; });
  });

  $effect(() => {
    if (!desktop || !configured) return;
    let mounted = true;
    let stop: (() => void) | undefined;
    void listen<Progress>('updater://progress', (event) => { progress = event.payload; }).then((unlisten) => {
      if (mounted) stop = unlisten;
      else unlisten();
    }).catch((reason) => { error = String(reason); });
    return () => { mounted = false; stop?.(); };
  });

  let update = $state<UpdateInfo | null>(null);

  // Show what an automatic check already found instead of checking again.
  $effect(() => {
    if (!desktop || !configured) return;
    void invoke<AutoUpdateCheck>('updater_auto_check').then((value) => {
      autoCheck = value.enabled;
      if (value.available && !update && !checking) { update = value.available; checked = true; }
    }).catch((reason) => { error = String(reason); });
  });

  async function toggleAutoCheck() {
    if (autoCheck === null || savingAutoCheck) return;
    savingAutoCheck = true;
    error = '';
    try { autoCheck = await invoke<boolean>('updater_set_auto_check', { enabled: !autoCheck }); }
    catch (reason) { error = String(reason); }
    finally { savingAutoCheck = false; }
  }

  async function check() {
    if (!desktop || !configured || checking || installing) return;
    checking = true;
    checked = false;
    error = '';
    update = null;
    progress = null;
    try {
      update = await invoke<UpdateInfo | null>('updater_check');
      checked = true;
    } catch (reason) { error = String(reason); }
    finally { checking = false; }
  }
  async function install() {
    if (!desktop || !configured || installing || !update) return;
    if (progress?.phase === 'staged') {
      installing = true;
      error = '';
      try {
        if (await confirmAction('서명 검증이 끝난 업데이트를 지금 설치하고 앱을 다시 시작할까요?', '설치 및 다시 시작')) {
          await invoke('updater_restart', { confirmed: true });
        }
      }
      // A failed install leaves the verified package staged in the backend.
      catch (reason) { error = String(reason); progress = { phase: 'staged', version: update.version }; }
      finally { installing = false; }
      return;
    }
    installing = true;
    error = '';
    progress = null;
    let staged: UpdateInfo | null = null;
    try {
      staged = update = await invoke<UpdateInfo>('updater_install');
      const restart = await confirmAction('서명 검증을 마쳤습니다. 지금 업데이트를 설치하고 앱을 다시 시작할까요? 취소하면 업데이트는 이번 실행 중에만 준비된 상태로 유지됩니다.', '설치 및 다시 시작');
      if (restart) await invoke('updater_restart', { confirmed: true });
      else progress = { phase: 'staged', version: staged.version };
    }
    // After a successful download, only the restart failed; keep the staged package.
    catch (reason) { error = String(reason); progress = staged ? { phase: 'staged', version: staged.version } : null; }
    finally { installing = false; }
  }
</script>

<div id="about">
  <h3 class="settings-group-title" id="about-title" tabindex="-1">정보</h3>
  <div class="settings-group">
    <div class="settings-row about-row"><span class="beat" aria-hidden="true"><i></i><i></i><i></i><i></i></span><span class="row-label">Rhythm<span class="row-detail">버전 <span>3.0.0-alpha.0</span> · GPL-3.0-or-later · github.com/Hiyabye/Rhythm을 바탕으로 만든 별도 빌드</span></span></div>
    {#if desktop && phone}
      <div class="settings-row stacked">
        <span class="row-label">앱 업데이트<span class="row-detail" id="phone-update">{platformReason || '휴대폰 앱은 업데이트를 확인하지 않습니다. 새 APK를 내려받아 직접 설치합니다.'}</span></span>
        <details class="manual-update-steps">
          <summary>설치 방법</summary>
          <ol class="manual-update">
            <li>이 빌드를 만든 저장소에서 새 APK를 받거나 직접 빌드합니다. 원본 Rhythm의 릴리스는 데이터 폴더가 다른 별도 앱이라 이 앱을 업데이트하지 않습니다.</li>
            <li>받은 APK의 SHA-256을 릴리스에 게시된 값과 비교합니다.</li>
            <li>휴대폰에서 APK를 열어 설치합니다. 처음이면 Android가 APK를 연 앱(파일 관리자나 브라우저)에 앱 설치를 허용할지 묻습니다.</li>
            <li>같은 서명의 APK는 지금 앱 위에 설치되어 공지, 설정과 저장한 로그인 정보가 그대로 남습니다. 서명이 다른 APK는 설치되지 않으며, 지우고 다시 설치하면 이 휴대폰의 자료가 지워집니다.</li>
          </ol>
          <p class="footnote">앱을 지우면 이 휴대폰의 자료와 저장한 로그인 정보가 함께 지워지고 Android 백업에도 남지 않습니다. 지우기 전에 위의 백업 및 복원에서 백업 파일을 만들어 두거나 기기 동기화를 켜 두세요. 다시 설치한 뒤 그 백업에서 복원하거나 Rhythm 계정에 다시 로그인해 자료를 받을 수 있습니다. 로그인 정보는 다시 넣어야 합니다.</p>
        </details>
      </div>
    {:else if desktop && linux}
      <div class="settings-row stacked">
        <span class="row-label">앱 업데이트<span class="row-detail" id="linux-update">{platformReason || 'Linux용 Rhythm은 앱 안에서 업데이트하지 않습니다. 새 .deb 파일을 받아 지금 설치된 것 위에 덮어 설치합니다.'}</span></span>
        <details class="manual-update-steps">
          <summary>설치 방법</summary>
          <ol class="manual-update">
            <li>트레이 메뉴의 Rhythm 종료를 누르거나, 트레이를 쓰지 않으면 창을 닫아 Rhythm을 완전히 종료합니다.</li>
            <li>필요하면 먼저 위의 백업 및 복원에서 백업 파일을 만듭니다.</li>
            <li>이 빌드를 만든 저장소에서 새 .deb 파일을 받거나 직접 빌드합니다. 원본 Rhythm의 릴리스는 데이터 폴더가 다른 별도 앱이라 이 앱을 업데이트하지 않습니다.</li>
            <li>터미널에서 <code>sha256sum</code>으로 .deb 파일의 SHA-256을 확인하고, 함께 받은 값과 같은지 비교합니다.</li>
            <li>그 폴더에서 <code>sudo apt install ./파일이름.deb</code>를 실행해 지금 설치된 것 위에 덮어 설치합니다.</li>
            <li>Rhythm을 다시 열고 보관한 공지와 설정이 그대로인지 확인합니다. 공지, 설정, AI 모델은 프로그램과 별도 폴더에 있어 덮어 설치해도 지워지지 않습니다.</li>
          </ol>
          <p class="footnote">이 .deb 파일에는 서명과 패키지 저장소가 없어 새 버전이 나와도 알림이 오지 않습니다. 패키지를 지워도(<code>sudo apt remove ohmyrhythm</code>) 공지, 설정, AI 모델과 운영체제 보안 저장소의 로그인 정보는 남습니다.</p>
        </details>
      </div>
    {:else if desktop && configured}
      <div class="settings-row"><span class="row-label">앱 업데이트<Hint label="앱 업데이트">GitHub 안정 채널에서 받은 업데이트의 서명과 기기 아키텍처를 확인한 뒤, 설치하고 다시 시작할지 묻습니다.</Hint>{#if checked && !update}<span class="row-detail" role="status">최신 버전입니다.</span>{/if}</span><button class="button secondary small" disabled={checking || installing} onclick={check}>{checking ? '확인 중…' : '업데이트 확인'}</button></div>
      <div class="settings-row"><span class="row-label">자동으로 업데이트 확인<Hint label="자동으로 업데이트 확인">앱이 실행 중일 때 하루에 한 번 GitHub에서 새 버전을 확인해 알려 드립니다. 내려받기와 설치는 직접 고를 때만 진행합니다.</Hint></span><button class="switch" class:on={autoCheck === true} role="switch" aria-label="자동으로 업데이트 확인" aria-checked={autoCheck === true} disabled={autoCheck === null || savingAutoCheck} onclick={toggleAutoCheck}><span></span></button></div>
      {#if update}<div class="settings-row"><span class="row-label">새 버전 {update.version}<span class="row-detail">{update.body ?? '서명된 안정 버전을 설치할 수 있습니다.'}</span>{#if progress}<span class="row-detail" role="status">{progress.phase === 'downloading' ? `다운로드 중${progress.total ? ` · ${Math.round((progress.downloaded ?? 0) / progress.total * 100)}%` : '…'}` : progress.phase === 'verifying' ? '다운로드한 서명 검증 중…' : progress.phase === 'installing' ? '검증된 업데이트를 설치 중…' : progress.phase === 'staged' ? '서명된 업데이트를 준비했습니다.' : '앱을 다시 시작합니다…'}</span>{/if}</span><button class="button small" disabled={installing} onclick={install}>{installing ? '업데이트 중…' : progress?.phase === 'staged' ? '설치 및 다시 시작' : '다운로드 및 설치'}</button></div>
      {:else if progress}<p class="footnote" role="status">{progress.phase === 'staged' ? '서명된 업데이트를 준비했습니다.' : '업데이트를 처리하고 있습니다…'}</p>{/if}
    {:else if desktop && configured === false}
      <div class="settings-row stacked">
        <span class="row-label">앱 업데이트<span class="row-detail">이 빌드는 앱 안 업데이트를 지원하지 않습니다. 새 버전은 직접 설치합니다.</span></span>
        <details class="manual-update-steps">
          <summary>설치 방법</summary>
          {#if isWindows}
          <ol class="manual-update">
            <li>Rhythm을 트레이 메뉴에서 완전히 종료합니다.</li>
            <li>필요하면 먼저 위의 백업 및 복원에서 백업 파일을 만듭니다.</li>
            <li>이 빌드를 만든 저장소에서 새 Windows 설치 파일을 받거나 직접 빌드합니다. 원본 Rhythm의 릴리스는 데이터 폴더가 다른 별도 앱이라 이 앱을 업데이트하지 않습니다.</li>
            <li>PowerShell에서 <code>Get-FileHash</code>로 설치 파일의 SHA-256을 확인하고, 릴리스에 게시된 값과 같은지 비교합니다.</li>
            <li>설치 파일을 실행해 같은 사용자 계정에 설치합니다.</li>
            <li>Rhythm을 다시 열고 보관한 공지와 설정이 그대로인지 확인합니다. 공지, 설정, AI 모델은 프로그램과 별도 폴더에 유지됩니다.</li>
          </ol>
          <p class="footnote">Windows 설치 파일에는 정식 코드 서명이 없어 처음 실행할 때 Windows 보안 경고가 표시될 수 있습니다. 확인 방법은 저장소의 README에 있습니다.</p>
          {:else}
          <ol class="manual-update">
            <li>메뉴 막대 아이콘이나 ⌘Q로 Rhythm을 완전히 종료합니다.</li>
            <li>필요하면 먼저 위의 백업 및 복원에서 백업 파일을 만듭니다.</li>
            <li>이 빌드를 만든 저장소에서 새 DMG를 받거나 직접 빌드합니다. 원본 Rhythm의 릴리스는 데이터 폴더가 다른 별도 앱이라 이 앱을 업데이트하지 않습니다.</li>
            <li>터미널에서 <code>shasum -a 256</code>으로 DMG의 SHA-256을 확인하고, 릴리스에 게시된 값과 같은지 비교합니다.</li>
            <li>DMG를 열고 Rhythm을 응용 프로그램 폴더로 끌어 기존 앱을 바꿉니다.</li>
            <li>Rhythm을 다시 열고 보관한 공지와 설정이 그대로인지 확인합니다. 공지, 설정, AI 모델은 앱과 별도로 저장되어 앱을 바꿔도 지워지지 않습니다.</li>
          </ol>
          <p class="footnote">Rhythm은 Ad-hoc 서명만 되어 있고 Apple 공증을 받지 않았습니다. 새 버전을 처음 열 때 macOS 보안 경고가 표시될 수 있습니다. 확인 방법은 저장소의 README에 있습니다.</p>
          {/if}
        </details>
      </div>
    {/if}
  </div>
  {#if desktop && !phone && configured && error}<div class="banner error" role="alert"><div><strong>업데이트를 완료하지 못했습니다</strong><p>{error}</p></div><button class="text-button" disabled={checking || installing} onclick={progress?.phase === 'staged' ? install : check}>다시 시도</button></div>{/if}
  {#if !desktop}<p class="footnote">업데이트 확인과 설치는 데스크톱 앱에서 사용할 수 있습니다.</p>{/if}
</div>
