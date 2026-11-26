<script lang="ts">
  import { onMount } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import type { CampusDormMenu, CampusSettings, CampusStatus } from './types';
  import { archiveError, localDayKey } from './archive-format';
  import { clock } from './clock.svelte';
  import { academicYear, dayLabel, dormMenus, momentLabel, mondayOf, shiftDay, spanLabel, weeklyMenus } from './campus';
  import Hint from './Hint.svelte';

  // 설정 › 생활 정보 (PHASE4-PLAN §2.7, DECISIONS D45, U26): the 학사 일정, 학생식당
  // 식단 and 기숙사 식단 switches, 받기, sent for the academic year the person
  // picks when they press it, and 식단 받기, sent when they press it or once a
  // day while they turned 하루 한 번 자동으로 받기 on.
  let { desktop, onextensions }: {
    desktop: boolean;
    // Opens 설정 › 확장 기능, where 서강대학교 공지 (whose feed brings the menu posts) is turned on.
    onextensions: () => void;
  } = $props();

  // campus/mod.rs CANCELLED: a 받기 stopped by 취소, a switch or the extension turned off.
  const CANCELLED = '학사 일정 받기를 취소했습니다.';
  // campus/cafeteria.rs CANCELLED: a 식단 받기 stopped by 취소, its switch or the extension turned off.
  const MENU_CANCELLED = '학생식당 식단 받기를 취소했습니다.';
  let status = $state<CampusStatus | null>(null);
  let loading = $state(true);
  let loadError = $state('');
  // A switch is being saved, and the refusal of the last one by switch.
  let saving = $state(false);
  let switchError = $state<{ id: keyof CampusSettings; message: string } | null>(null);
  // This pane's own 받기, awaited here. One left running by an earlier visit shows through the status alone.
  let fetching = $state(false);
  let cancelling = $state(false);
  let error = $state('');
  let feedback = $state('');
  const today = localDayKey(new Date());
  // The academic year today falls in until the person picks another.
  let year = $state(academicYear(today));
  // The menu post of this week, read while 기숙사 식단 is on; null until read or when it could not be.
  let menus = $state<CampusDormMenu[] | null>(null);
  // This pane's own 식단 받기, awaited here. The automatic one, or one left running by an earlier visit, shows through the status alone.
  let menuFetching = $state(false);
  let menuCancelling = $state(false);
  let menuError = $state('');
  let menuFeedback = $state('');
  const thisMonday = mondayOf(today);
  let active = true;

  let running = $derived(fetching || Boolean(status?.calendar.fetching));
  // The years the page offered at its last read, the years kept and this academic year, newest first.
  let years = $derived([...new Set([...(status?.calendar.offered_years ?? []), ...(status?.calendar.years.map((row) => row.year) ?? []), academicYear(today)])].sort((a, b) => b - a));
  let kept = $derived(new Set(status?.calendar.years.map((row) => row.year) ?? []));
  let failed = $derived(status?.calendar.last?.result === 'failed' ? status.calendar.last : null);
  let menuRunning = $derived(menuFetching || Boolean(status?.cafeteria.fetching));
  // The weeks read from this one on (this week and the next); older reads are not listed.
  let menuWeeks = $derived((status?.cafeteria.weeks ?? []).filter((week) => week.monday >= thisMonday).sort((a, b) => a.monday.localeCompare(b.monday)));
  let menuFailed = $derived(status?.cafeteria.last?.result === 'failed' ? status.cafeteria.last : null);

  onMount(() => {
    void load();
    return () => { active = false; };
  });
  // A 받기 started before this pane opened, or the automatic 식단 받기: follow it until it ends.
  $effect(() => {
    if (!(status?.calendar.fetching && !fetching) && !(status?.cafeteria.fetching && !menuFetching)) return;
    const timer = window.setInterval(() => void reread(), 1000);
    return () => window.clearInterval(timer);
  });

  async function load() {
    loading = true;
    loadError = '';
    try {
      const next = await invoke<CampusStatus>('campus_status');
      if (!active) return;
      status = next;
      if (next.settings.dorm_menu) await readMenus();
    } catch (reason) {
      if (active) loadError = archiveError(reason);
    } finally {
      if (active) loading = false;
    }
  }
  async function reread() {
    try {
      const next = await invoke<CampusStatus>('campus_status');
      if (!active) return;
      status = next;
      if (!next.calendar.fetching && !fetching) cancelling = false;
      if (!next.cafeteria.fetching && !menuFetching) menuCancelling = false;
    } catch { /* The pane keeps what it read last. */ }
  }
  async function readMenus() {
    try {
      const rows = weeklyMenus(await dormMenus(today, today));
      if (active) menus = rows;
    } catch {
      if (active) menus = null;
    }
  }

  async function toggle(id: keyof CampusSettings) {
    if (saving || !status) return;
    const value = !status.settings[id];
    saving = true;
    switchError = null;
    try {
      // Saved over the stored pair, so another window's change to the other switch stays.
      const stored = await invoke<CampusStatus>('campus_status');
      const next = await invoke<CampusStatus>('campus_save_settings', { settings: { ...stored.settings, [id]: value } });
      if (!active) return;
      status = next;
      if (id === 'dorm_menu') {
        menus = null;
        if (value) await readMenus();
      }
    } catch (reason) {
      if (!active) return;
      switchError = { id, message: archiveError(reason) };
      await reread();
    } finally {
      if (active) saving = false;
    }
  }

  async function fetchYear() {
    if (running || !status) return;
    const chosen = year;
    fetching = true;
    error = '';
    feedback = '';
    try {
      const next = await invoke<CampusStatus>('campus_fetch_calendar', { year: chosen });
      if (!active) return;
      status = next;
      const read = next.calendar.years.find((row) => row.year === chosen);
      feedback = read
        ? `${chosen}학년도 학사 일정 ${read.events}개를 받았습니다.${read.skipped ? ` 형식이 달라 건너뛴 줄이 ${read.skipped}개 있습니다.` : ''}`
        : `${chosen}학년도 학사 일정을 받았습니다.`;
    } catch (reason) {
      if (!active) return;
      const message = archiveError(reason);
      if (message === CANCELLED) feedback = message;
      else error = message;
      await reread();
    } finally {
      if (active) {
        fetching = false;
        cancelling = false;
      }
    }
  }
  function weekName(monday: string): string {
    if (monday === thisMonday) return '이번 주';
    if (monday === shiftDay(thisMonday, 7)) return '다음 주';
    return `${dayLabel(monday, today)} 주`;
  }
  async function fetchMenu() {
    if (menuRunning || !status) return;
    menuFetching = true;
    menuError = '';
    menuFeedback = '';
    try {
      const next = await invoke<CampusStatus>('campus_fetch_cafeteria');
      if (!active) return;
      status = next;
      const days = (monday: string) => next.cafeteria.weeks.find((week) => week.monday === monday)?.days ?? 0;
      const coming = days(shiftDay(thisMonday, 7));
      menuFeedback = `학생식당 식단을 받았습니다. 식단이 있는 날은 이번 주 ${days(thisMonday)}일, 다음 주 ${coming}일입니다.${coming ? '' : ' 다음 주 식단은 아직 올라오지 않았습니다.'}`;
    } catch (reason) {
      if (!active) return;
      const message = archiveError(reason);
      if (message === MENU_CANCELLED) menuFeedback = message;
      else menuError = message;
      await reread();
    } finally {
      if (active) {
        menuFetching = false;
        menuCancelling = false;
      }
    }
  }
  async function cancelMenu() {
    if (menuCancelling) return;
    menuCancelling = true;
    menuError = '';
    const own = menuFetching;
    try {
      await invoke<CampusStatus>('campus_cancel_cafeteria');
      // This pane's 식단 받기 ends when it answers with the cancellation; another one ends in the status.
      if (active && !own) await reread();
    } catch (reason) {
      if (!active) return;
      menuError = archiveError(reason);
      menuCancelling = false;
    }
  }
  async function cancel() {
    if (cancelling) return;
    cancelling = true;
    error = '';
    const own = fetching;
    try {
      await invoke<CampusStatus>('campus_cancel_fetch');
      // This pane's 받기 ends when it answers with the cancellation; one from an earlier visit ends in the status.
      if (active && !own) await reread();
    } catch (reason) {
      if (!active) return;
      error = archiveError(reason);
      cancelling = false;
    }
  }
</script>

<div id="campus-settings" aria-busy={loading || running}>
  {#if !desktop}
    <p class="muted">생활 정보는 데스크톱 앱에서 정할 수 있습니다.</p>
  {:else if loading}
    <p class="loading" role="status">생활 정보를 불러오는 중입니다…</p>
  {:else if !status}
    <p class="archive-error" role="alert">{loadError || '생활 정보를 불러오지 못했습니다.'}<button class="text-button" onclick={() => void load()}>다시 시도</button></p>
  {:else}
    <section id="campus-calendar" aria-labelledby="campus-calendar-heading">
      <div class="settings-group-title"><h3 id="campus-calendar-heading">학사 일정</h3><Hint label="학사 일정">학교 홈페이지(www.sogang.ac.kr)의 학사 일정입니다. 받기를 누를 때만 고른 학년도의 일정을 받고, 저절로 받지 않습니다. 받은 일정은 캘린더와 앞으로 7일에 하루 종일 항목으로 보이고, 설정 › 학기에서 개강일로 고를 수 있습니다. 학교가 일정을 고치면 다시 받아 주세요.</Hint></div>
      <div class="settings-group">
        <div class="settings-row"><span class="row-label">학사 일정<span class="row-detail">캘린더와 앞으로 7일에 보입니다. 끄면 받은 일정은 남지만 보이지 않습니다.</span></span><button class="switch" class:on={status.settings.academic_calendar} role="switch" aria-checked={status.settings.academic_calendar} aria-label="학사 일정" disabled={saving} onclick={() => void toggle('academic_calendar')}><span></span></button></div>
        {#if status.settings.academic_calendar}
          <div class="settings-row campus-fetch">
            <label class="row-label" for="campus-year">받을 학년도</label>
            <select id="campus-year" bind:value={year} disabled={running}>
              {#each years as option (option)}<option value={option}>{option}학년도</option>{/each}
            </select>
            {#if running}
              <span class="campus-running">받는 중…</span>
              <button class="button secondary small" disabled={cancelling} onclick={() => void cancel()}>취소</button>
            {:else}
              <button class="button small" onclick={() => void fetchYear()}>{kept.has(year) ? '다시 받기' : '받기'}</button>
            {/if}
          </div>
          {#each status.calendar.years as row (row.year)}
            <div class="settings-row campus-year"><span class="row-label">{row.year}학년도<span class="row-detail">일정 {row.events}개{#if row.skipped}{' · '}건너뛴 줄 {row.skipped}개{/if}{' · '}{momentLabel(row.fetched_at, clock.format)}에 받음</span></span></div>
          {:else}
            <div class="settings-row campus-year"><span class="row-label campus-empty">아직 받은 학사 일정이 없습니다. 학년도를 고르고 받기를 누르세요.</span></div>
          {/each}
        {/if}
      </div>
      {#if switchError?.id === 'academic_calendar'}<p class="archive-error" role="alert">{switchError.message}</p>{/if}
      {#if status.settings.academic_calendar}
        <p class="footnote campus-note">받기는 학교 홈페이지에 수집 규칙(robots.txt)과 그 학년도의 학사 일정 페이지를 요청합니다. 날짜가 페이지의 정해진 표기가 아니거나 적힌 요일과 맞지 않는 줄은 지어 넣지 않고 건너뛴 줄로 셉니다.</p>
        {#if error}<p class="archive-error" role="alert">{error}</p>
        {:else if failed}<p class="archive-error campus-failed">마지막 받기({failed.year}학년도, {momentLabel(failed.at, clock.format)})에 실패했습니다. {failed.error ?? ''}</p>{/if}
      {/if}
      <p class="archive-feedback" role="status" aria-live="polite">{running ? '학사 일정을 받는 중입니다.' : feedback}</p>
    </section>

    <section id="campus-cafeteria" aria-labelledby="campus-cafeteria-heading">
      <div class="settings-group-title"><h3 id="campus-cafeteria-heading">학생식당 식단</h3><Hint label="학생식당 식단">학교 홈페이지(www.sogang.ac.kr) › 생활 정보 › 식당식단표의 학생식당(우정원) 식단입니다. 식단 받기를 누르거나 하루 한 번 자동으로 받기를 켜 둘 때만 이번 주와 다음 주 식단을 받습니다. 받은 식단은 오늘의 앞으로 7일과, 캘린더에서 날짜를 고르면 글자로 보입니다. 학교 자료에 가격과 알레르기 정보는 없습니다.</Hint></div>
      <div class="settings-group">
        <div class="settings-row"><span class="row-label">학생식당 식단<span class="row-detail">오늘의 앞으로 7일과 캘린더에 보입니다. 끄면 받은 식단은 남지만 보이지 않습니다.</span></span><button class="switch" class:on={status.settings.cafeteria_menu} role="switch" aria-checked={status.settings.cafeteria_menu} aria-label="학생식당 식단" disabled={saving} onclick={() => void toggle('cafeteria_menu')}><span></span></button></div>
        {#if status.settings.cafeteria_menu}
          <div class="settings-row campus-fetch">
            <span class="row-label">이번 주와 다음 주 식단</span>
            {#if menuRunning}
              <span class="campus-running">받는 중…</span>
              <button class="button secondary small" disabled={menuCancelling} onclick={() => void cancelMenu()}>취소</button>
            {:else}
              <button class="button small" onclick={() => void fetchMenu()}>식단 받기</button>
            {/if}
          </div>
          <div class="settings-row"><span class="row-label">하루 한 번 자동으로 받기<span class="row-detail">앱이 켜져 있는 동안 하루에 한 번 받습니다. 그날 이미 받았으면 다시 받지 않습니다.</span></span><button class="switch" class:on={status.settings.cafeteria_daily} role="switch" aria-checked={status.settings.cafeteria_daily} aria-label="하루 한 번 자동으로 받기" disabled={saving} onclick={() => void toggle('cafeteria_daily')}><span></span></button></div>
          {#each menuWeeks as week (week.monday)}
            <div class="settings-row campus-menu-week"><span class="row-label">{weekName(week.monday)}<span class="row-detail">{week.days ? `식단 있는 날 ${week.days}일` : '올라온 식단 없음'}{#if week.skipped}{' · '}건너뛴 코너 {week.skipped}개{/if}{' · '}{momentLabel(week.fetched_at, clock.format)}에 받음</span></span></div>
          {:else}
            <div class="settings-row campus-menu-week"><span class="row-label campus-empty">아직 받은 식단이 없습니다. 식단 받기를 누르세요.</span></div>
          {/each}
        {/if}
      </div>
      {#if switchError?.id === 'cafeteria_menu' || switchError?.id === 'cafeteria_daily'}<p class="archive-error" role="alert">{switchError.message}</p>{/if}
      {#if status.settings.cafeteria_menu}
        <p class="footnote campus-note">식단 받기는 학교 홈페이지에 수집 규칙(robots.txt)과 이번 주·다음 주 학생식당 식단을 요청합니다. 식단은 학교 사정으로 바뀔 수 있으니 받은 지 오래되었으면 다시 받아 주세요.</p>
        {#if menuError}<p class="archive-error" role="alert">{menuError}</p>
        {:else if menuFailed}<p class="archive-error campus-failed">마지막 식단 받기({menuFailed.automatic ? '자동, ' : ''}{momentLabel(menuFailed.at, clock.format)})에 실패했습니다. {menuFailed.error ?? ''}</p>{/if}
      {/if}
      <p class="archive-feedback" role="status" aria-live="polite">{menuRunning ? '학생식당 식단을 받는 중입니다.' : menuFeedback}</p>
    </section>

    <section id="campus-dorm" aria-labelledby="campus-dorm-heading">
      <div class="settings-group-title"><h3 id="campus-dorm-heading">기숙사 식단</h3><Hint label="기숙사 식단">서강대학교 공지 피드에 올라오는 벨라르미노 학사(기숙사)의 주간 식단 글입니다. 오늘의 앞으로 7일과 캘린더에 그 주의 식단 글을 한 줄로 잇고, 누르면 글을 엽니다. 식단은 글 속 이미지라 메뉴 글자나 알레르기 정보는 보이지 않습니다.</Hint></div>
      <div class="settings-group">
        <div class="settings-row"><span class="row-label">기숙사 식단<span class="row-detail">기숙사에 살 때 켜 두세요. 새 글을 따로 받지 않고 공지 피드에 온 글을 씁니다.</span></span><button class="switch" class:on={status.settings.dorm_menu} role="switch" aria-checked={status.settings.dorm_menu} aria-label="기숙사 식단" disabled={saving} onclick={() => void toggle('dorm_menu')}><span></span></button></div>
        {#if status.settings.dorm_menu && menus}
          <div class="settings-row campus-week"><span class="row-label">이번 주<span class="row-detail">{#if menus.length}{spanLabel(menus[0].start_day, menus[0].end_day, today)} 식단 글이 있습니다.{:else}오늘이 든 주의 식단 글이 아직 없습니다.{/if}</span></span></div>
        {/if}
      </div>
      {#if switchError?.id === 'dorm_menu'}<p class="archive-error" role="alert">{switchError.message}</p>{/if}
      {#if status.settings.dorm_menu && !status.notices_enabled}
        <p class="ai-caution campus-caution" role="note">서강대학교 공지 확장 기능이 꺼져 있어 새 식단 글이 오지 않습니다. 이미 받은 글은 그대로 보입니다.<button class="text-button" onclick={onextensions}>확장 기능 설정 열기</button></p>
      {/if}
    </section>
  {/if}
</div>

<style>
  #campus-settings .archive-feedback:empty { display: none; }
  .campus-fetch { flex-wrap: wrap; }
  .campus-fetch .row-label { flex: 1 1 120px; }
  .campus-running { font-size: 12.5px; color: var(--secondary); }
  .campus-empty { font-weight: 400; color: var(--secondary); }
  .campus-note { margin: 6px 0 0 4px; word-break: keep-all; }
  .campus-failed { margin-top: 6px; }
  .campus-caution { display: block; margin: 10px 0 0; font-size: 12.5px; line-height: 1.6; word-break: keep-all; }
  .campus-caution .text-button { margin-left: 6px; }
  /* The phone (PHASE6-PLAN §2.1–2.2): the small print two steps up. */
  :global(:root[data-form=phone]) .campus-running, :global(:root[data-form=phone]) .campus-caution { font-size: 14px; }
</style>
