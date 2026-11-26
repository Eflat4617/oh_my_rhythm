import type { Page } from '@playwright/test';
import type { AssistantPrices, AssistantProvider, AssistantReasoningEffort, AssistantServer, ChatgptModel, PlannerError } from '../../src/lib/types';

// The mocked `assistant_*` commands and the `assistant` extension (AI 도우미).
// fixture.ts knows neither, so this wraps the IPC `mockDesktop` installs (call
// it first): `assistant_*` invokes are answered here and recorded in
// `window.__fixture.calls` like the others, and every snapshot the shell reads
// gets the `assistant` extension right after `planner`, as the backend lists
// it. It mirrors src-tauri/src/assistant (commands.rs, model.rs, endpoint.rs,
// keys.rs, error.rs): the Korean `{ code, message, issues }` rejections, the
// 추론 강도 (none unless picked),
// changes refused while the extension is off (but forgetting the key), a key
// kept per origin and deleted when the origin changes, consent per host, the
// 공지에서 요건 읽기 switch (on unless given; turning it off stops the notice
// reads planner-fixture.ts holds). Like the backend it keeps only which
// origins have a key, never a key itself.
//   await mockDesktop(page, { extensions: { planner: true } });
//   await mockAssistant(page, { model: 'deepseek-chat' });
// The provider and ChatGPT (B36, B37; mod.rs `route`, chatgpt/commands.rs): a
// Rhythm 계정's device (`account`) whose server runs the tasks with its AI
// (`server`, null when it holds no key) or whose ChatGPT runs them, and ChatGPT
// on this device: 연결 waits for `finishChatgptSignIn` (the browser) or 취소,
// 끊기 says whether OpenAI confirmed the revocation, the model list is
// `chatgptModels`. It never holds a token.

export interface AssistantFixtureOptions {
  /** Whether the `assistant` extension is on; true unless given. */
  enabled?: boolean;
  /** The saved address: DeepSeek's (as migration 046 fills it) unless given, null once cleared. */
  base_url?: string | null;
  /** Empty unless given (DECISIONS D25). */
  model?: string;
  /** 추론 강도 (migration 056): none unless given. */
  reasoningEffort?: AssistantReasoningEffort | null;
  /** Migration 046's 0.15 / 0.60 / 0.003 unless given. */
  prices?: Partial<AssistantPrices>;
  /** Origins with a saved key. */
  keys?: string[];
  /** Whether this device has a credential store; true unless given. */
  keyStorage?: boolean;
  consent?: { granted: boolean; host: string; at?: string } | null;
  /** The owner's saved limits; the defaults ($0.20, $5.00) apply while null. */
  budget?: { daily_usd: number; monthly_usd: number } | null;
  /** The estimated spend of the owner's day and month. */
  spend?: { day_usd: number; month_usd: number };
  /** One error per command, thrown on its next call only. */
  failNext?: Record<string, PlannerError>;
  /** 공지에서 요건 읽기 (migration 050): on unless given. */
  noticeRequirements?: boolean;
  /** The provider: `api_key` unless given (the account's in a Rhythm 계정). */
  provider?: AssistantProvider;
  /** Logged in to a Rhythm 계정; false unless given. */
  account?: boolean;
  /** The account server's AI (a round heard of it); null: the server holds no key. */
  server?: AssistantServer | null;
  /** Device sync is on, and the server answered; both true unless given. */
  syncOn?: boolean;
  reachable?: boolean;
  /** ChatGPT on this device: available, not connected unless given. */
  chatgpt?: Partial<ChatgptFixture>;
  /** The models `assistant_chatgpt_models` lists. */
  chatgptModels?: ChatgptModel[];
  /** Whether 끊기 hears OpenAI confirm the revocation; true unless given. */
  chatgptRevoked?: boolean;
  /** The tokens of the day's and the month's ChatGPT calls. */
  chatgptTokens?: { day: number; month: number };
}

export interface ChatgptFixture { available: boolean; connected: boolean; email: string | null; plan_usage: boolean; model: string | null }

/** How a sign-in waiting for the browser ends: signed in (with or without plan usage), or refused with an error. */
export type ChatgptSignIn = { email: string; plan_usage?: boolean } | { error: PlannerError };

export interface AssistantFixtureState {
  enabled: boolean;
  base_url: string | null;
  model: string;
  reasoning_effort: AssistantReasoningEffort | null;
  prices: AssistantPrices;
  keys: string[];
  keyStorage: boolean;
  consent: { granted: boolean; host: string; at: string } | null;
  budget: { daily_usd: number; monthly_usd: number } | null;
  spend: { day_usd: number; month_usd: number };
  noticeRequirements: boolean;
  provider: AssistantProvider;
  account: boolean;
  server: AssistantServer | null;
  syncOn: boolean;
  reachable: boolean;
  chatgpt: ChatgptFixture & { signing_in: boolean };
  chatgptModels: ChatgptModel[];
  chatgptRevoked: boolean;
  chatgptTokens: { day: number; month: number };
}

export async function mockAssistant(page: Page, options: AssistantFixtureOptions = {}) {
  await page.addInitScript((options: AssistantFixtureOptions) => {
    const pageWindow = window as any;
    const internals = pageWindow.__TAURI_INTERNALS__;
    const fixture = pageWindow.__fixture;
    if (!internals || !fixture) throw new Error('mockAssistant needs mockDesktop first');
    const copy = <T,>(value: T): T => JSON.parse(JSON.stringify(value));
    const failNext: Record<string, PlannerError> = { ...(options.failNext ?? {}) };
    const state: AssistantFixtureState = {
      enabled: options.enabled ?? true,
      base_url: options.base_url === undefined ? 'https://api.deepseek.com' : options.base_url,
      model: options.model ?? '',
      reasoning_effort: options.reasoningEffort ?? null,
      prices: { input_usd_per_m: 0.15, output_usd_per_m: 0.6, cached_input_usd_per_m: 0.003, ...(options.prices ?? {}) },
      keys: [...(options.keys ?? [])],
      keyStorage: options.keyStorage ?? true,
      consent: options.consent ? { at: '2026-11-20T03:00:00+00:00', ...options.consent } : null,
      budget: options.budget ?? null,
      spend: options.spend ?? { day_usd: 0, month_usd: 0 },
      noticeRequirements: options.noticeRequirements ?? true,
      provider: options.provider ?? 'api_key',
      account: options.account ?? false,
      server: options.server === undefined ? null : options.server,
      syncOn: options.syncOn ?? true,
      reachable: options.reachable ?? true,
      chatgpt: { available: true, connected: false, email: null, plan_usage: false, model: null, ...(options.chatgpt ?? {}), signing_in: false },
      chatgptModels: options.chatgptModels ?? [{ slug: 'gpt-5.5', display_name: 'GPT-5.5' }, { slug: 'gpt-5.5-mini', display_name: 'GPT-5.5 mini' }],
      chatgptRevoked: options.chatgptRevoked ?? true,
      chatgptTokens: options.chatgptTokens ?? { day: 0, month: 0 },
    };
    // A sign-in waiting for the browser: finishChatgptSignIn or 취소 ends it.
    let signIn: { done: (outcome: ChatgptSignIn) => void } | null = null;
    let plannerOn = false;
    let clock = Date.parse('2026-11-24T01:00:00.000Z');

    const error = (code: string, message: string, issues: { path: string; message: string }[] = []) => ({ code, message, issues });
    // AssistantError::invalid: the only issue's message, or a general one.
    const invalid = (issues: { path: string; message: string }[]) => error('validation_failed', issues.length === 1 ? issues[0].message : '입력값을 확인해 주세요.', issues);
    const field = (path: string, message: string) => invalid([{ path, message }]);
    const FORBIDDEN = error('forbidden', 'AI 도우미 확장 기능이 꺼져 있습니다.');
    const NO_ADDRESS = '먼저 주소를 저장해 주세요.';

    // endpoint.rs: an HTTPS URL without user information, query or fragment, an ASCII host of at most 64 characters.
    const endpoint = (text: string) => {
      text = text.trim();
      if (!text) throw '주소를 입력해 주세요.';
      if (new TextEncoder().encode(text).length > 512) throw '주소가 너무 깁니다.';
      const host = '주소의 호스트는 영문, 숫자와 기호 64자 이내여야 합니다.';
      const malformed = '주소 형식을 확인해 주세요. 예: https://api.deepseek.com';
      if (!/^[\x00-\x7f]*$/.test(text)) throw host;
      if (/[\x00-\x20\x7f]/.test(text)) throw malformed;
      let url: URL;
      try { url = new URL(text); } catch { throw malformed; }
      if (url.protocol !== 'https:') throw '주소는 https://로 시작해야 합니다.';
      if (url.username || url.password) throw '주소에 사용자 이름이나 비밀번호를 넣을 수 없습니다.';
      if (text.includes('?') || text.includes('#')) throw '주소에 ?나 # 뒤의 부분을 넣을 수 없습니다.';
      if (!url.hostname) throw malformed;
      if (url.hostname.length > 64) throw host;
      return { base_url: url.href.replace(/\/+$/, ''), origin: url.origin, host: url.hostname };
    };
    const saved = () => {
      if (!state.base_url) return null;
      try { return endpoint(state.base_url); } catch { return null; }
    };
    const budget = () => state.budget ? { ...state.budget, saved: true } : { daily_usd: 0.2, monthly_usd: 5, saved: false };
    const spend = () => {
      const limits = budget();
      return { ...state.spend, daily_limit_usd: limits.daily_usd, monthly_limit_usd: limits.monthly_usd, chatgpt_day_tokens: state.chatgptTokens.day, chatgpt_month_tokens: state.chatgptTokens.month };
    };
    const consented = (host: string) => Boolean(state.consent?.granted && state.consent.host === host);
    // mod.rs chatgpt_blocked (after the extensions): a credential store, a sign-in with plan usage, a model.
    const chatgptBlocked = () => !state.chatgpt.available ? 'no_key_store' : !state.chatgpt.connected ? 'chatgpt_not_connected'
      : !state.chatgpt.plan_usage ? 'chatgpt_plan_off' : !state.chatgpt.model ? 'no_model' : null;
    // mod.rs through / through_chatgpt (a Rhythm 계정) and here (outside one, ChatGPT).
    const routed = (): string | null => {
      if (state.provider === 'chatgpt') {
        const here = chatgptBlocked() ?? (consented('chatgpt') ? null : 'no_consent');
        if (!state.account || here === null || ['chatgpt_plan_off', 'no_model', 'no_consent'].includes(here)) return here;
        if (!state.syncOn) return 'sync_off';
        if (!state.reachable) return 'server_offline';
        return consented('chatgpt') ? null : 'no_consent';
      }
      if (!state.syncOn) return 'sync_off';
      if (!state.server) return 'server_no_ai';
      if (!state.reachable) return 'server_offline';
      return consented(state.server.host) ? null : 'no_consent';
    };
    const shownHost = () => state.provider === 'chatgpt' ? 'chatgpt' : state.account ? state.server?.host ?? null : saved()?.host ?? null;
    // commands.rs status and Facts::blocked.
    const status = () => {
      const current = saved();
      const keySaved = Boolean(current && state.keyStorage && state.keys.includes(current.origin));
      let blocked: string | null = null;
      if (!state.enabled) blocked = 'extension_off';
      else if (!plannerOn) blocked = 'planner_off';
      else if (state.account || state.provider === 'chatgpt') blocked = routed();
      else if (!current) blocked = 'no_address';
      else if (!state.model) blocked = 'no_model';
      else if (!state.keyStorage) blocked = 'no_key_store';
      else if (!keySaved) blocked = 'no_key';
      else if (!(state.consent?.granted && state.consent.host === current.host)) blocked = 'no_consent';
      else if (state.budget && (state.budget.daily_usd === 0 || state.budget.monthly_usd === 0)) blocked = 'budget_off';
      const executor = !state.account ? 'device' : state.provider === 'api_key' ? 'server' : state.chatgpt.connected ? 'device' : 'chatgpt';
      return copy({
        base_url: current?.base_url ?? null, host: shownHost(), model: state.model, reasoning_effort: state.reasoning_effort, prices: state.prices,
        key_saved: keySaved, key_storage: state.keyStorage, consent: state.consent, budget: budget(), spend: spend(),
        ready: blocked === null, blocked, notice_requirements: state.noticeRequirements,
        executor, server: state.account ? state.server : null,
        provider: state.provider,
        chatgpt: state.chatgpt,
        account: state.account,
      });
    };
    const writable = () => { if (!state.enabled) throw FORBIDDEN; };
    const PRICE = '단가는 100만 토큰당 0달러에서 1,000달러 사이로 적어 주세요.';
    const BUDGET = '예산은 0달러에서 1,000달러 사이로 적어 주세요. 0이면 AI를 쓰지 않습니다.';

    const handle = (command: string, args: any) => {
      const failure = failNext[command];
      if (failure) { delete failNext[command]; throw copy(failure); }
      switch (command) {
        case 'assistant_status': return status();
        case 'assistant_spend': return copy(spend());
        case 'assistant_save_settings': {
          const input = args.settings;
          const issues: { path: string; message: string }[] = [];
          let next: ReturnType<typeof endpoint> | null = null;
          if (String(input.base_url).trim()) {
            try { next = endpoint(input.base_url); } catch (message) { issues.push({ path: 'base_url', message: String(message) }); }
          }
          const model = String(input.model).trim();
          if ([...model].length > 200) issues.push({ path: 'model', message: '모델 이름은 200자 이내로 적어 주세요.' });
          else if (/[\x00-\x1f\x7f-\x9f]/.test(model)) issues.push({ path: 'model', message: '모델 이름에 쓸 수 없는 글자가 있습니다.' });
          // model.rs: null or left out sends none; any other name is refused.
          const effort = input.reasoning_effort ?? null;
          if (effort !== null && !['low', 'medium', 'high'].includes(effort)) issues.push({ path: 'reasoning_effort', message: '추론 강도는 목록에 있는 값으로 골라 주세요.' });
          const prices: Record<string, number> = {};
          for (const path of ['input_usd_per_m', 'output_usd_per_m', 'cached_input_usd_per_m']) {
            const usd = input[path];
            const micros = Math.round(usd * 1_000_000);
            if (typeof usd !== 'number' || !Number.isFinite(usd) || usd < 0 || micros > 1_000_000_000) issues.push({ path, message: PRICE });
            else prices[path] = micros / 1_000_000;
          }
          if (issues.length) throw invalid(issues);
          writable();
          const previous = saved();
          if (previous && previous.origin !== next?.origin && state.keyStorage) state.keys = state.keys.filter((origin) => origin !== previous.origin);
          state.base_url = next?.base_url ?? null;
          state.model = model;
          state.reasoning_effort = effort;
          state.prices = prices as unknown as AssistantPrices;
          return status();
        }
        case 'assistant_save_key': {
          const key = String(args.key).trim();
          if (!key) throw field('key', 'API 키를 입력해 주세요.');
          if (key.length > 512 || !/^[\x21-\x7e]+$/.test(key)) throw field('key', 'API 키는 공백 없이 영문, 숫자와 기호로 512자 이내여야 합니다.');
          writable();
          const current = saved();
          if (!current) throw field('base_url', NO_ADDRESS);
          if (!state.keyStorage) throw error('internal_error', '이 기기에는 API 키를 둘 운영체제 보안 저장소가 없습니다.');
          if (!state.keys.includes(current.origin)) state.keys.push(current.origin);
          return status();
        }
        case 'assistant_forget_key': {
          const current = saved();
          if (current && state.keyStorage) state.keys = state.keys.filter((origin) => origin !== current.origin);
          return status();
        }
        case 'assistant_set_consent': {
          writable();
          const host = shownHost();
          if (!host) throw state.account ? error('illegal_transition', '계정 서버의 AI를 확인하지 못했습니다.') : field('base_url', NO_ADDRESS);
          if (host !== args.host) throw error('illegal_transition', '그사이 주소가 바뀌었습니다. 받는 곳을 다시 확인해 주세요.');
          state.consent = { granted: Boolean(args.granted), host, at: new Date(clock += 1000).toISOString() };
          return status();
        }
        case 'assistant_save_provider': {
          if (!['api_key', 'chatgpt'].includes(args.provider)) throw field('provider', 'AI 공급자는 목록에 있는 값으로 골라 주세요.');
          writable();
          state.provider = args.provider;
          return status();
        }
        case 'assistant_chatgpt_connect': {
          writable();
          if (!state.chatgpt.available) throw error('internal_error', '이 기기에는 ChatGPT 연결을 둘 운영체제 보안 저장소가 없습니다.');
          state.chatgpt.signing_in = true;
          return new Promise((resolve, reject) => {
            signIn = { done: (outcome) => {
              signIn = null;
              state.chatgpt.signing_in = false;
              if ('error' in outcome) { reject(copy(outcome.error)); return; }
              Object.assign(state.chatgpt, { connected: true, email: outcome.email, plan_usage: outcome.plan_usage ?? true, model: state.chatgpt.model ?? state.chatgptModels[0]?.slug ?? null });
              state.provider = 'chatgpt';
              resolve(status());
            } };
          });
        }
        case 'assistant_chatgpt_cancel': {
          signIn?.done({ error: error('illegal_transition', 'ChatGPT 연결을 멈췄습니다.') });
          return null;
        }
        case 'assistant_chatgpt_disconnect': {
          Object.assign(state.chatgpt, { connected: false, plan_usage: false });
          return { revoked: state.chatgptRevoked, status: status() };
        }
        case 'assistant_chatgpt_models': {
          writable();
          if (!state.chatgpt.connected) throw error('unauthenticated', '이 기기에 ChatGPT가 연결되어 있지 않습니다. 다시 연결해 주세요.');
          return copy(state.chatgptModels);
        }
        case 'assistant_chatgpt_select_model': {
          writable();
          if (!state.chatgptModels.some((model) => model.slug === args.model)) throw field('model', '모델은 ChatGPT가 보여 준 목록에서 골라 주세요.');
          state.chatgpt.model = args.model;
          return status();
        }
        case 'assistant_save_notice_requirements': {
          writable();
          state.noticeRequirements = Boolean(args.enabled);
          // Runs::cancel_prefixed(NOTICE_READ_PREFIX, SettingsChanged): only the notice reads stop.
          if (!state.noticeRequirements) pageWindow.__plannerFixture?.noticeSettingsChanged?.();
          return status();
        }
        case 'assistant_save_budget': {
          const input = args.budget;
          const valid = (usd: unknown) => typeof usd === 'number' && Number.isFinite(usd) && usd >= 0 && usd <= 1000;
          const issues = (['daily_usd', 'monthly_usd'] as const).filter((path) => !valid(input[path])).map((path) => ({ path, message: BUDGET }));
          if (issues.length) throw invalid(issues);
          writable();
          state.budget = { daily_usd: input.daily_usd, monthly_usd: input.monthly_usd };
          return status();
        }
        default:
          throw `테스트에서 예상하지 않은 명령: ${command}`;
      }
    };

    // The backend lists `assistant` right after `planner` (extensions/mod.rs BUILT_IN).
    const withAssistant = (value: any) => {
      if (value && typeof value === 'object' && Array.isArray(value.extensions)) {
        plannerOn = value.extensions.some((extension: any) => extension.id === 'planner' && extension.enabled);
        let entry = value.extensions.find((extension: any) => extension.id === 'assistant');
        if (!entry) {
          entry = { id: 'assistant', display_name: 'AI 도우미', description: '직접 넣은 OpenAI 호환 주소의 AI가 계획 세우기와 말로 적기를 돕습니다. 동의한 뒤, 버튼을 누를 때만 예산 안에서 보냅니다.', available: true };
          value.extensions.splice(value.extensions.findIndex((extension: any) => extension.id === 'planner') + 1, 0, entry);
        }
        entry.enabled = state.enabled;
      }
      return value;
    };

    const base = internals.invoke;
    internals.invoke = async (command: string, args: any = {}, ...rest: unknown[]) => {
      if (command.startsWith('assistant_')) {
        fixture.calls.push({ command, args: copy(args) });
        return handle(command, args);
      }
      if (command === 'set_extension' && args.id === 'assistant') {
        fixture.calls.push({ command, args: copy(args) });
        state.enabled = Boolean(args.enabled);
        // fixture.ts has no such extension: answer with its snapshot, leaving no extra call in the log.
        const snapshot = base('get_snapshot', {});
        fixture.calls.pop();
        return withAssistant(await snapshot);
      }
      return withAssistant(await base(command, args, ...rest));
    };
    pageWindow.__assistantFixture = {
      state: () => copy(state),
      // What assistant_status answers now, for other mocks (말로 적기) that gate on it; not a recorded call.
      status: () => status(),
      change: (changes: Partial<AssistantFixtureState>) => { Object.assign(state, copy(changes)); },
      failNext: (command: string, failure: PlannerError) => { failNext[command] = failure; },
      finishSignIn: (outcome: ChatgptSignIn) => { if (!signIn) throw new Error('No ChatGPT sign-in waits'); signIn.done(outcome); },
    };
  }, options);
}

/** What the mocked backend keeps: which origins have a key, never a key. */
export async function assistantState(page: Page): Promise<AssistantFixtureState> {
  return page.evaluate(() => (window as any).__assistantFixture.state());
}

/** A change made elsewhere (another window, or the AI's own spend) that the pane has not read. */
export async function changeAssistant(page: Page, changes: Partial<AssistantFixtureState>) {
  await page.evaluate((changes) => (window as any).__assistantFixture.change(changes), changes);
}

/** Fails the command's next call with `failure`, after the page has loaded. */
export async function failAssistantNext(page: Page, command: string, failure: PlannerError) {
  await page.evaluate(({ command, failure }) => (window as any).__assistantFixture.failNext(command, failure), { command, failure });
}

/** The browser finished (or refused) the ChatGPT sign-in the pane waits for. */
export async function finishChatgptSignIn(page: Page, outcome: ChatgptSignIn) {
  await page.evaluate((outcome) => (window as any).__assistantFixture.finishSignIn(outcome), outcome);
}
