pub mod app_widgets;
pub mod auto_level;
pub mod backup;
pub mod band;
pub mod bigram;
pub mod callsign_reach;
pub mod chart;
pub mod confusion;
pub mod contest;
pub mod contest_keys;
pub mod contest_results;
pub mod credits;
pub mod discard;
pub mod display;
pub mod elsewhere;
pub mod endurance;
pub mod envelope;
pub mod figures;
pub mod file_pick;
#[cfg(feature = "desktop")]
pub mod floating;
pub mod forecast;
pub mod hear_qso;
pub mod heatmap;
pub mod help;
pub mod home;
pub mod lesson;
pub mod letters;
pub mod listen;
pub mod listen_qsos;
pub mod notice;
pub mod odds;
pub mod paddle;
pub mod privacy;
pub mod results;
pub mod sampling;
pub mod scores;
pub mod sending;
pub mod settings;
pub mod settings_charset;
pub mod settings_station;
pub mod standing;
pub mod stats;
pub mod stats_detail;
pub mod sync;
pub mod sync_pip;
pub mod tips;
pub mod today;
pub mod tour;
pub mod training;
pub mod widgets;
#[cfg(feature = "desktop")]
mod window_menu;

#[cfg(test)]
mod backup_tests;
#[cfg(test)]
mod history_tests;
#[cfg(test)]
mod render_tests;
#[cfg(test)]
mod settings_tests;
#[cfg(test)]
mod styles_tests;
