# Cybercampus fixtures

Synthetic pages that keep the element structure, class names, scripts and date
formats of eClass (`eclass.sogang.ac.kr`) pages observed on 2026-11-06 with a
Korean `Accept-Language`. Course names, keys, people, numbers and text are
invented; no page of a real account is committed.

| File | Route |
| --- | --- |
| `terms.html` | `GET /ilos/main/rg/regular_register_list_form.acl` (excerpt of its script) |
| `courses.html` | `POST /ilos/main/rg/regular_register_list.acl`: the course cards observed on 2026-11-24 (V1), each stating its meeting (`월,수 10:30~11:45`) before its credits |
| `courses_list.html` | The same route's earlier `ul.lecture_list` layout (2026-11-06), which states no meeting |
| `notice_list.html` | `POST /ilos/cls/st/notice/notice_list.acl` |
| `notice_view.html` | `POST /ilos/cls/st/notice/notice_view_pop.acl` |
| `efile_list.html` | `POST /ilos/cls/st/co/efile_list.acl` (shape from rycont/eclass-cli tests) |
| `activity.html` | `POST /ilos/cls/st/activity/activity_list.acl` with `type=report` |
| `report_submitted.html`, `report_open.html` | `GET /ilos/cls/st/report/report_view_form.acl?RT_SEQ=` |
| `todo.html` | `POST /ilos/mp/todo_list.acl` |

The pages the connector reads only when the person asks (`reads.rs`, DECISIONS U35) follow the element classes rycont/eclass-cli reads and the shapes the live check of 2026-11-25 reported (counts and masked shapes only, X6). Rooms in the parser's own tests are invented: the front page stated none.

| File | Route |
| --- | --- |
| `submain.html`, `submain_online.html` | `GET /ilos/cls/st/submain/submain_form.acl` after entering a course: `span.lecture_time` as observed (`월,수 10:30~11:45`), and a course whose time is words |
| `files_list.html`, `files_empty.html` | `POST /ilos/cls/st/files/files_list.acl` (강의자료): week headings, posts, `a.file_down` links and sizes; an empty list |
| `notification_list.html`, `notification_empty.html` | `POST /ilos/mp/notification_list.acl`: `a.notification_content` rows calling `goSubjectPage` |
| `syllabus_plan.html`, `syllabus_empty.html` | `POST /ilos/main/rg/regular_view_plan.acl`: professor, e-mail and the `plan_download.acl` link (whitespace inside its `href`, as eclass-cli notes), plus invented table, script and button to sanitize; a course without a plan |
