import type { AssistantBlocked, AssistantStatus } from './types';
import { isLinux } from './platform';

// Shared words of the AI 도우미 screens (설정 › AI 도우미, and the consent dialog
// an AI path may open). The assistant commands reject like the planner's
// (`{ code, message, issues }`), so read their failures with `plannerError`.

/** Why AI stays manual now, as one sentence. */
export const blockedText: Record<AssistantBlocked, string> = {
  extension_off: 'AI 도우미 확장 기능이 꺼져 있습니다.',
  planner_off: '계획 확장 기능을 켜야 AI 도우미를 쓸 수 있습니다.',
  no_address: '주소를 저장해야 합니다.',
  no_model: '모델 이름을 저장해야 합니다.',
  // Linux has Secret Service, which can be missing or locked (설정 › AI 도우미 says which).
  no_key_store: isLinux
    ? '운영체제 보안 저장소(Secret Service)가 응답하지 않거나 잠겨 있어 API 키를 쓸 수 없습니다.'
    : '이 기기에는 API 키를 둘 운영체제 보안 저장소가 없습니다.',
  no_key: 'API 키를 저장해야 합니다.',
  no_consent: '보내는 내용에 동의해야 합니다.',
  budget_off: '예산이 0달러라 보내지 않습니다.',
  unavailable: '설정이나 보안 저장소를 읽지 못했습니다. 잠시 뒤 다시 열어 주세요.',
  // A Rhythm 계정's tasks run on its server (B36), or on a device of the account with ChatGPT (B37).
  sync_off: '기기 동기화가 켜져 있어야 AI 작업을 계정 서버에 맡길 수 있습니다.',
  server_no_ai: '계정 서버에 AI 키가 없어 서버가 AI 작업을 실행하지 않습니다. 서버 운영자에게 알려 주세요.',
  server_offline: '계정 서버에 닿지 않아 지금은 AI를 쓸 수 없습니다. 서버에 다시 닿으면 쓸 수 있습니다.',
  // ChatGPT on this device (B37).
  chatgpt_not_connected: '이 기기에 ChatGPT가 연결되어 있지 않습니다. ChatGPT로 계속하기를 눌러 연결해 주세요.',
  chatgpt_plan_off: 'ChatGPT 요금제 사용을 허용하지 않아 보내지 않습니다. ChatGPT로 계속하기를 다시 눌러 허용해 주세요.',
};

/** Why AI stays manual now, as one sentence for this status: a few reasons read otherwise with ChatGPT. */
export function blockedLine(status: Pick<AssistantStatus, 'blocked' | 'provider'>): string {
  if (!status.blocked) return '';
  if (status.provider === 'chatgpt') {
    if (status.blocked === 'no_key_store') {
      return isLinux
        ? '운영체제 보안 저장소(Secret Service)가 응답하지 않거나 잠겨 있어 이 기기에 ChatGPT를 연결할 수 없습니다.'
        : '이 기기에는 ChatGPT 연결을 둘 운영체제 보안 저장소가 없습니다.';
    }
    if (status.blocked === 'no_model') return 'ChatGPT 모델을 정하지 못했습니다. 모델을 골라 주세요.';
  }
  return blockedText[status.blocked];
}

/**
 * ChatGPT's usage settings, where the person reviews what the app used of the plan (OpenAI's Sign in with
 * ChatGPT UI/UX guidelines: "Manage usage").
 */
export const CHATGPT_USAGE_URL = 'https://chatgpt.com/settings/usage';

/** The provider's name as the AI 도우미 screens say it. */
export function providerName(status: Pick<AssistantStatus, 'provider' | 'account'>): string {
  if (status.provider === 'chatgpt') return 'ChatGPT';
  return status.account ? '서버의 공용 키' : 'API 키';
}

/** A token count in Korean digits grouping. */
export function tokensText(count: number): string {
  return `토큰 ${count.toLocaleString('ko-KR')}개`;
}

/** Dollars with two to four decimals, so the cost of a few calls still shows. */
export function usdText(value: number): string {
  if (value > 0 && value < 0.0001) return '$0.0001 미만';
  return `$${value.toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 4 })}`;
}

/** Whether the owner's consent is on record for the address's host now. */
export function consentedFor(status: Pick<AssistantStatus, 'consent' | 'host'>): boolean {
  return Boolean(status.host && status.consent?.granted && status.consent.host === status.host);
}

/** The origin (`https://host[:port]`) of an address as typed; null when it is not an HTTPS URL. */
export function originOf(address: string): string | null {
  try {
    const url = new URL(address.trim());
    return url.protocol === 'https:' ? url.origin : null;
  } catch {
    return null;
  }
}
