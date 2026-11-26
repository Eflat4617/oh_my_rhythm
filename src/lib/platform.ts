// The WebView's user agent identifies the host OS (WebView2 reports "Windows NT", Android's WebView
// "Android"). Used only to choose platform-specific instructions and the phone shell, never for
// security decisions.
export const isWindows = typeof navigator !== 'undefined' && /Windows/i.test(navigator.userAgent);
export const isAndroid = typeof navigator !== 'undefined' && /Android/i.test(navigator.userAgent);
// WebKitGTK reports "X11; Linux" (Android's WebView says "Linux; Android", which is the phone).
export const isLinux = typeof navigator !== 'undefined' && /Linux/i.test(navigator.userAgent) && !isAndroid;
/** Where this device keeps logins and keys, as the settings' hints name it. */
export const credentialStoreName = isAndroid
  ? 'Android Keystore가 지키는 이 앱의 저장소'
  : isLinux
    ? '운영체제 보안 저장소(GNOME 키링이나 KWallet 같은 Secret Service)'
    : '운영체제 보안 저장소(Keychain 또는 Credential Manager)';
