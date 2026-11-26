import type { Page } from '@playwright/test';
import type { CybercampusServerJob } from '../../src/lib/types';

// The server's side of 사이버캠퍼스 on a device of a Rhythm 계정 (src-tauri/src/archive/cybercampus/server.rs;
// PHASE8-PLAN §2.8, B35). fixture.ts knows none of it, so this wraps the IPC `mockDesktop` installs (call it
// first): `cybercampus_status` gains the account's `server` view, and the five server commands are answered
// here and recorded in `window.__fixture.calls`. As the backend: handing over takes the login saved here (or
// the one given) and deletes it here; taking back with a login checks it as eClass would (only "right") and
// saves it here, without one only deletes the server's; 새로고침 starts the server's fetch unless it waits
// for the key, and an unreachable server refuses with the sentence the person reads.
//   await mockDesktop(page, { cybercampusId: '20990001', sourceList: [...] });
//   await mockCybercampusServer(page, { onServer: false });

export interface CybercampusServerOptions {
  /** Whether the account keeps the login on its server; null: not heard since the app opened. */
  onServer?: boolean | null;
  reachable?: boolean;
  job?: Partial<CybercampusServerJob>;
  interval?: number | null;
}

export const UNREACHABLE = '서버에 닿지 않아 사이버캠퍼스를 새로 가져오지 못했습니다.';
export const WAITING_FOR_KEY = '열쇠를 기다리는 중입니다. 로그인한 기기가 열리면 이어집니다.';

export async function mockCybercampusServer(page: Page, options: CybercampusServerOptions = {}) {
  await page.addInitScript((options: CybercampusServerOptions) => {
    const pageWindow = window as any;
    const internals = pageWindow.__TAURI_INTERNALS__;
    const fixture = pageWindow.__fixture;
    if (!internals || !fixture) throw new Error('mockCybercampusServer needs mockDesktop first');
    const copy = <T,>(value: T): T => JSON.parse(JSON.stringify(value));
    const state = pageWindow.__cybercampusServer = {
      onServer: options.onServer ?? false,
      reachable: options.reachable ?? true,
      interval: options.interval ?? null,
      job: { state: 'idle', problem: null, message: null, interval_minutes: null, last_attempt_at: null, last_success_at: null, ...options.job },
    };
    const original = internals.invoke;
    // The backend's own calls stay out of the record.
    const quietly = async (command: string, args: any = {}) => {
      const result = await original(command, args);
      fixture.calls.pop();
      return result;
    };
    const status = () => ({ on_server: state.onServer, reachable: state.reachable, job: state.onServer ? copy(state.job) : null, interval_minutes: state.interval });
    internals.invoke = async (command: string, args: any = {}) => {
      if (command === 'cybercampus_status') {
        const local = await original(command, args);
        return { ...local, server: { on_server: state.onServer, interval_minutes: state.interval } };
      }
      if (!command.startsWith('cybercampus_server_')) return original(command, args);
      fixture.calls.push({ command, args: copy(args) });
      switch (command) {
        case 'cybercampus_server_status': return status();
        case 'cybercampus_server_hand_over': {
          if (!state.reachable) throw '서버에 닿지 않아 로그인을 맡기지 못했습니다.';
          const local = await quietly('cybercampus_status');
          if (!local.id && !args.id) throw '서버에 맡길 로그인이 없습니다. 학번과 비밀번호를 넣어 주세요.';
          await quietly('cybercampus_forget_login');
          state.onServer = true;
          return status();
        }
        case 'cybercampus_server_take_back': {
          if (args.id !== undefined && args.password !== 'right') throw '사이버캠퍼스 로그인에 실패했습니다. 아이디와 비밀번호를 확인해 다시 저장해 주세요.';
          if (!state.reachable) throw '서버에 닿지 않아 로그인을 되돌리지 못했습니다.';
          state.onServer = false;
          if (args.id !== undefined) await quietly('cybercampus_save_login', { id: args.id, password: args.password });
          return status();
        }
        case 'cybercampus_server_refresh':
          if (!state.reachable) throw '서버에 닿지 않아 사이버캠퍼스를 새로 가져오지 못했습니다.';
          if (state.job.state === 'idle') Object.assign(state.job, { state: 'running', message: '자료구조실습 강좌를 확인하고 있습니다.', last_attempt_at: new Date().toISOString() });
          return copy(state.job);
        case 'cybercampus_server_interval': {
          const minutes = args.minutes ?? null;
          if (minutes !== null && (minutes < 30 || minutes > 1440)) throw '서버의 사이버캠퍼스 간격은 30분에서 24시간 사이로 골라 주세요.';
          state.interval = minutes;
          return minutes;
        }
        default: throw `unknown command ${command}`;
      }
    };
  }, options);
}

/** The server's fetch ends now (its next status says so). */
export async function finishServerFetch(page: Page) {
  await page.evaluate(() => {
    const now = new Date().toISOString();
    Object.assign((window as any).__cybercampusServer.job, { state: 'idle', message: null, problem: null, last_attempt_at: now, last_success_at: now });
  });
}

/** The server can (or cannot) be reached from now on. */
export async function serverReachable(page: Page, reachable: boolean) {
  await page.evaluate((reachable) => { (window as any).__cybercampusServer.reachable = reachable; }, reachable);
}
