use crate::storage::Store;
use serde::Serialize;

pub const NOTICES: &str = "sogang_notices";
pub const CYBERCAMPUS: &str = "cybercampus";
pub const SEARCH: &str = "search";
pub const SAVED: &str = "saved";
pub const RECOMMENDATIONS: &str = "recommendations";
pub const WEEK: &str = "week";
pub const CALENDAR: &str = "calendar";
pub const PLANNER: &str = "planner";
pub const SEMESTER: &str = "semester";
pub const ASSISTANT: &str = "assistant";
pub const AI: &str = "ai";
pub const PROACTIVE: &str = "proactive";
pub const STUDIUM: &str = "studium";
pub const CAMPUS: &str = "campus";

#[derive(Serialize)]
pub struct ExtensionInfo {
    pub id: &'static str,
    pub display_name: &'static str,
    pub description: &'static str,
    pub available: bool,
    pub enabled: bool,
}

/// Every feature beyond the core shell is a built-in extension, listed in the
/// order the UI shows them. Nothing is loaded from outside the app.
const BUILT_IN: [(&str, &str, &str); 14] = [
    (
        NOTICES,
        "서강대학교 공지",
        "구독한 학교 공지의 원문, 첨부 자료와 변경 이력을 이 기기에 보관합니다.",
    ),
    (
        CYBERCAMPUS,
        "사이버캠퍼스",
        "eClass에 로그인해 수강 과목의 공지와 과제·마감을 가져옵니다.",
    ),
    (SEARCH, "탐색", "보관한 공지를 검색하고 조건으로 걸러 봅니다."),
    (SAVED, "보관함", "저장한 공지를 한곳에 모아 봅니다."),
    (
        RECOMMENDATIONS,
        "나를 위한 소식",
        "관심사와 반응을 바탕으로 오늘 볼 만한 공지를 골라 줍니다.",
    ),
    (
        WEEK,
        "앞으로 7일",
        "다가오는 일주일의 공지와 마감을 날짜별로 보여 줍니다.",
    ),
    (
        CALENDAR,
        "캘린더",
        "과제 마감과 공지 속 날짜를 달력으로 보고, 직접 만든 할 일을 앞으로 7일에도 표시합니다.",
    ),
    // The planner's data is always there (migration 043); this switch shows
    // its screens and lets them write (DECISIONS D17).
    (
        PLANNER,
        "계획",
        "과제나 공지에서 계획을 세워 할 일로 나누고, 가용 시간에 맞춘 오늘의 블록과 집중 시간을 보여 줍니다.",
    ),
    // Terms, timetables and exams over the planner (DECISIONS D38): the
    // switch shows their screens and lets them write; classes keep blocking
    // their time while it is off (migration 049).
    (
        SEMESTER,
        "학기",
        "학기 날짜와 시간표, 시험을 넣어 두면 수업과 시험 시간을 계획에서 비워 둡니다.",
    ),
    // A remote LLM over the address the user enters (DECISIONS U5, D24):
    // only from an explicit action, after consent and a budget reservation.
    (
        ASSISTANT,
        "AI 도우미",
        "직접 넣은 OpenAI 호환 주소의 AI가 계획 세우기와 말로 적기를 돕습니다. 동의한 뒤, 버튼을 누를 때만 예산 안에서 보냅니다.",
    ),
    (
        AI,
        "AI 분류",
        "작은 분류 모델이 이 기기에서 공지를 주제별로 나누고, 비슷한 공지, 뜻으로 찾는 검색과 마감이 가까운 기회 모아 보기를 켭니다.",
    ),
    (
        PROACTIVE,
        "알림·백그라운드",
        "앱이 켜져 있는 동안 새 공지를 확인하고 알림을 보냅니다. 로그인 시 실행과 트레이도 여기서 정합니다.",
    ),
    (
        STUDIUM,
        "열람실",
        "선택한 열람실의 빈 좌석 수와 번호를 직접 확인합니다.",
    ),
    // The academic calendar, the 학생식당's menu and the dormitory's menu posts
    // (DECISIONS D45, U26): the calendar is requested only when the user
    // presses 받기 (migration 051), the menu when they press 식단 받기 or once a
    // day while they turned that on (migration 054).
    (
        CAMPUS,
        "생활 정보",
        "학교 홈페이지의 학사 일정과 학생식당 식단, 기숙사 주간 식단 글을 캘린더와 앞으로 7일에 함께 보여 줍니다. 학사 일정과 학생식당 식단은 직접 받기를 누르거나 켜 둔 자동 받기로만 학교에서 가져옵니다.",
    ),
];

/// The extension that owns a catalog source family.
pub fn owner(family: &str) -> &'static str {
    if family == crate::archive::cybercampus::FAMILY {
        CYBERCAMPUS
    } else {
        NOTICES
    }
}

pub struct Registry {
    jobs: std::sync::Arc<crate::archive::sync::Controller>,
    studium: std::sync::Arc<crate::studium::controller::Controller>,
    feed: std::sync::Arc<crate::feed::Controller>,
    /// The AI 도우미's runs in flight (`AppState::assistant` shares them).
    assistant: std::sync::Arc<crate::assistant::Runs>,
    /// 생활 정보's 학사 일정 받기 and 식단 받기 in flight.
    campus: std::sync::Arc<crate::campus::Fetcher>,
}
impl Registry {
    pub fn new(
        jobs: std::sync::Arc<crate::archive::sync::Controller>,
        studium: std::sync::Arc<crate::studium::controller::Controller>,
        feed: std::sync::Arc<crate::feed::Controller>,
    ) -> Self {
        Self {
            jobs,
            studium,
            feed,
            assistant: crate::assistant::Runs::new(),
            campus: crate::campus::Fetcher::new(),
        }
    }
    /// 생활 정보's 받기 in flight, which turning `campus` off, maintenance and
    /// exit cancel.
    pub fn campus(&self) -> &std::sync::Arc<crate::campus::Fetcher> {
        &self.campus
    }
    /// The AI 도우미's run registry, which turning `assistant` or `planner`
    /// off cancels.
    pub fn assistant_runs(&self) -> &std::sync::Arc<crate::assistant::Runs> {
        &self.assistant
    }
    pub fn list(&self, store: &Store) -> Result<Vec<ExtensionInfo>, String> {
        BUILT_IN
            .iter()
            .map(|&(id, display_name, description)| {
                Ok(ExtensionInfo {
                    id,
                    display_name,
                    description,
                    available: true,
                    enabled: store.enabled(id)?,
                })
            })
            .collect()
    }
    /// Records the choice. Disabling a source extension signals archive
    /// cancellation under the caller's store lock, the same lock job admission
    /// takes, so no job of its sources can start or continue afterwards. Work
    /// that needs to await (AI, lifecycle) is stopped by the calling command.
    pub fn set(&self, store: &Store, id: &str, enabled: bool) -> Result<(), String> {
        if !BUILT_IN.iter().any(|&(known, ..)| known == id) {
            return Err("등록되지 않은 확장 기능입니다.".into());
        }
        // The caller holds Store's lock, which also protects admission. Commit
        // the preference before irreversible cancellation/clearing so a failed
        // write leaves the currently enabled extension and its work intact.
        store.set_enabled(id, enabled)?;
        if !enabled {
            self.stop_work(id);
        }
        Ok(())
    }
    /// Stops the work in flight of `id`, which is off now: what turning it
    /// off here does after saving the switch, also for an extension another
    /// device turned off (device sync applied the switch). The caller holds
    /// Store's lock, which also protects admission.
    pub fn stop_work(&self, id: &str) {
        if matches!(id, NOTICES | CYBERCAMPUS) {
            self.jobs.cancel();
        }
        if id == CYBERCAMPUS {
            self.jobs.cybercampus.session.reads.cancel();
        }
        if id == NOTICES {
            self.feed.cancel();
            self.jobs.bodies.cancel();
        }
        if id == STUDIUM {
            self.studium.cancel();
            self.studium.clear();
        }
        if id == CAMPUS {
            self.campus.cancel();
        }
        // AI needs both: every run stops, and every later attempt of a run
        // that missed the abort finds the extension off and sends nothing.
        if matches!(id, ASSISTANT | PLANNER) {
            self.assistant
                .cancel_all(crate::assistant::AbortCause::ExtensionOff);
        }
    }
    pub fn stop_all(&self) {
        self.jobs.cancel();
        self.jobs.cybercampus.session.reads.cancel();
        self.campus.cancel();
        self.studium.cancel();
        self.feed.cancel();
        self.jobs.bodies.cancel();
        self.assistant.close(crate::assistant::AbortCause::Shutdown);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operational_extension_preserves_preferences_without_automatic_networking() {
        let (_directory, store) = crate::storage::temp_store();
        let registry = Registry::new(
            crate::archive::sync::Controller::new(),
            crate::studium::controller::Controller::new(),
            Default::default(),
        );
        let listed = registry.list(&store).unwrap();
        assert_eq!(
            listed.iter().map(|e| e.id).collect::<Vec<_>>(),
            [
                NOTICES,
                CYBERCAMPUS,
                SEARCH,
                SAVED,
                RECOMMENDATIONS,
                WEEK,
                CALENDAR,
                PLANNER,
                SEMESTER,
                ASSISTANT,
                AI,
                PROACTIVE,
                STUDIUM,
                CAMPUS
            ]
        );
        // A new profile starts with every extension off.
        assert!(listed.iter().all(|e| !e.enabled && e.available));
        registry.set(&store, NOTICES, true).unwrap();
        registry.set(&store, AI, true).unwrap();
        let enabled = registry.list(&store).unwrap();
        let on = |listing: &[ExtensionInfo], id: &str| {
            listing.iter().find(|e| e.id == id).unwrap().enabled
        };
        assert!(on(&enabled, NOTICES) && on(&enabled, AI));
        assert!(!on(&enabled, CYBERCAMPUS));
        registry.set(&store, NOTICES, false).unwrap();
        assert!(!on(&registry.list(&store).unwrap(), NOTICES));
        assert_eq!(store.settings().unwrap().theme, "system");
        assert!(registry.set(&store, "unknown", true).is_err());
    }

    #[test]
    fn planner_starts_off_and_toggling_it_keeps_its_data() {
        let (_directory, store, _clock) = crate::storage::planner::temp_planner_store();
        let registry = Registry::new(
            crate::archive::sync::Controller::new(),
            crate::studium::controller::Controller::new(),
            Default::default(),
        );
        let planner = |registry: &Registry| {
            registry
                .list(&store)
                .unwrap()
                .into_iter()
                .find(|e| e.id == PLANNER)
                .unwrap()
        };
        let listed = planner(&registry);
        assert_eq!(listed.display_name, "계획");
        assert!(listed.available && !listed.enabled);
        registry.set(&store, PLANNER, true).unwrap();
        assert!(planner(&registry).enabled);
        let created = store
            .planner_write(|unit| {
                ohmydate_app::tasks::create(
                    unit,
                    &ohmydate_domain::TaskCreate {
                        title: "보고서".into(),
                        ..Default::default()
                    },
                )
            })
            .unwrap();
        registry.set(&store, PLANNER, false).unwrap();
        assert!(!planner(&registry).enabled);
        let kept = store
            .planner_read(|unit| ohmydate_app::tasks::get(unit, &created.id))
            .unwrap();
        assert_eq!(kept, Some(created));
    }

    #[test]
    fn semester_starts_off_and_toggling_it_keeps_its_terms() {
        let (_directory, store, _clock) = crate::storage::planner::temp_planner_store();
        let registry = Registry::new(
            crate::archive::sync::Controller::new(),
            crate::studium::controller::Controller::new(),
            Default::default(),
        );
        let semester = |registry: &Registry| {
            registry
                .list(&store)
                .unwrap()
                .into_iter()
                .find(|e| e.id == SEMESTER)
                .unwrap()
        };
        let listed = semester(&registry);
        assert_eq!(listed.display_name, "학기");
        assert!(listed.available && !listed.enabled);
        registry.set(&store, SEMESTER, true).unwrap();
        assert!(semester(&registry).enabled);
        let term = store
            .planner_write(|unit| {
                ohmydate_app::semester::create_term(
                    unit,
                    &ohmydate_app::semester::TermCreate {
                        title: "2027년 1학기".into(),
                        start_date: "2027-03-02".into(),
                        end_date: "2027-06-19".into(),
                    },
                )
            })
            .unwrap();
        registry.set(&store, SEMESTER, false).unwrap();
        assert!(!semester(&registry).enabled);
        let kept = store.planner_read(ohmydate_app::semester::terms).unwrap();
        assert_eq!(kept, [term]);
    }

    #[test]
    fn cybercampus_family_has_its_own_extension() {
        assert_eq!(owner(crate::archive::cybercampus::FAMILY), CYBERCAMPUS);
        assert_eq!(owner("engineering"), NOTICES);
    }

    #[test]
    fn studium_can_toggle_without_changing_targets_or_starting_work() {
        let (_directory, store) = crate::storage::temp_store();
        let registry = Registry::new(
            crate::archive::sync::Controller::new(),
            crate::studium::controller::Controller::new(),
            Default::default(),
        );
        assert!(!store.enabled(STUDIUM).unwrap());
        registry.set(&store, STUDIUM, true).unwrap();
        store
            .studium_save_preferences(&["5".into(), "6".into()], "6")
            .unwrap();
        registry.set(&store, STUDIUM, false).unwrap();
        assert!(!store.enabled(STUDIUM).unwrap());
        assert_eq!(store.studium_preferences().unwrap().view_room, "6");
        assert_eq!(store.studium_preferences().unwrap().room_ids, ["5", "6"]);
    }
}
