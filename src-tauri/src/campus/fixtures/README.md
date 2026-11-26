# 생활 정보 fixtures

Synthetic pages only; no captured response is committed.

| File | Follows | Used by |
| --- | --- | --- |
| `academic-calendar.html` | `GET https://www.sogang.ac.kr/ko/academic-support/calendar?tab=1` (Nuxt server rendering) as observed on 2026-11-24: the real wrappers and class names, with the academic year changed to 2031 and invented events; the real page's inline CSS, site menu and footer (about 976 KB in all) are left out | `campus/calendar_tests.rs`, `campus/tests.rs` |
| `cafeteria-week.json` | `POST https://www.sogang.ac.kr/api/api/v1/mainKo/menuList` for one week (Monday–Friday) as observed on 2026-11-24 (B23). The real keys, order and value forms, with the week moved to 2031-03-03 and invented dishes and origin text | `campus/cafeteria_tests.rs`, `campus/tests.rs` |
| `cafeteria-next-week.json` | The same request for a week not posted yet: five days, every `menuInfo` null | `campus/cafeteria_tests.rs`, `campus/tests.rs` |
| `cafeteria-holiday.json` | The same request for a week with holidays: menus Monday–Wednesday, `menuInfo` null on Thursday and Friday, and the breakfast corner spelled with a space as it was in September | `campus/cafeteria_tests.rs` |

The cases `academic-calendar.html` holds on purpose (all seen on the real page): a same-month range, a range across months under the later month's header, a range across the new year, a date without the period after the month, two rows on one day, a date cell without a date, a wrong weekday, a time inside an event name, and the same rows drawn twice (wide and narrow screens).

The menu fixtures keep, on purpose, the forms seen in the three real weeks: five corners in the same order every day, dishes on lines split by `\n` (no tags), `*` joining a side dish inside a line, ` / ` between choices, the `(O)` mark, a raw `&`, a corner whose `menu` is the one-character `*` placeholder (Friday's 일품), and `origin` as `<br>`-separated HTML ending in two notes.
