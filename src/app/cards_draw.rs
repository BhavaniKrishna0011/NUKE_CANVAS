//! Drawing for the chart and compare cards.

use egui::Ui;
use nuke_desktop::cards::{ChartStyle, Series};

/// Loaded compare images.
#[derive(Default)]
pub struct Pictures {}

impl Pictures {
    /// Forgets the images of paths no card shows any more.
    pub fn keep(&mut self, _paths: &[&str]) {}
}

pub fn chart(_ui: &mut Ui, _style: ChartStyle, _labels: &[String], _series: &[Series]) {}

pub fn compare(_ui: &mut Ui, _pictures: &mut Pictures, _before: &str, _after: &str, _captions: &[String]) {}
