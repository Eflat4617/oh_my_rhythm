//! The planner inside Rhythm (DECISIONS D1, D2, D15–D17): Tauri commands
//! over the planner core's use-cases. The tables and transactions are the
//! store's (`storage::planner`); this module holds the command payloads
//! (`model`), the error the frontend reads (`error`) and the commands.
#[cfg(test)]
mod ai_flow_tests;
pub(crate) mod capture;
#[cfg(test)]
mod capture_tests;
pub(crate) mod commands;
#[cfg(test)]
mod commitment_tests;
pub(crate) mod error;
#[cfg(test)]
mod estimation_tests;
#[cfg(test)]
mod exam_tests;
#[cfg(test)]
mod flow_tests;
pub(crate) mod intake_ai;
#[cfg(test)]
mod intake_ai_tests;
#[cfg(test)]
mod intake_tests;
pub(crate) mod model;
#[cfg(test)]
mod note_tests;
pub(crate) mod notice;
#[cfg(test)]
mod notice_tests;
pub(crate) mod overview;
#[cfg(test)]
mod overview_tests;
#[cfg(test)]
pub(crate) mod plan_tests;
#[cfg(test)]
mod project_tests;
#[cfg(test)]
mod proposal_tests;
#[cfg(test)]
mod replan_tests;
#[cfg(test)]
mod semester_tests;
#[cfg(test)]
pub(crate) mod session_tests;
#[cfg(test)]
mod template_tests;
#[cfg(test)]
mod term_flow_tests;
#[cfg(test)]
mod tests;
