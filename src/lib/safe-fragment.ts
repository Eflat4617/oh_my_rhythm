/**
 * Copies backend-sanitized HTML (`crates/sources` `sanitize`) into fresh elements of an allowlist, as the reader does:
 * no images (nothing here is fetched from the network to show), and a link only as `data-external-url` for an explicit
 * click through `archive_open_original`. Used for a 강의계획서 page (`CybercampusCourses.svelte`).
 */
const allowed = new Set(['p', 'div', 'span', 'br', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'ul', 'ol', 'li', 'table', 'thead', 'tbody', 'tfoot',
  'tr', 'td', 'th', 'caption', 'strong', 'b', 'em', 'i', 'u', 's', 'sub', 'sup', 'blockquote', 'pre', 'code', 'hr', 'a', 'dl', 'dt', 'dd']);
const blocked = new Set(['script', 'style', 'iframe', 'object', 'embed', 'svg', 'math', 'form', 'input', 'button', 'link', 'meta', 'img']);

export function safeFragment(html: string): string {
  const parsed = new DOMParser().parseFromString(html, 'text/html');
  const output = document.createElement('div');
  const copy = (node: Node, parent: HTMLElement) => {
    if (node.nodeType === Node.TEXT_NODE) { parent.append(document.createTextNode(node.textContent ?? '')); return; }
    if (!(node instanceof Element)) return;
    const tag = node.tagName.toLowerCase();
    if (blocked.has(tag)) return;
    if (!allowed.has(tag)) { for (const child of [...node.childNodes]) copy(child, parent); return; }
    const element = document.createElement(tag);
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
    for (const child of [...node.childNodes]) copy(child, element);
    if (element.dataset.externalUrl) element.append(document.createTextNode(' ↗'));
    parent.append(element);
  };
  for (const node of [...parsed.body.childNodes]) copy(node, output);
  return output.innerHTML;
}
