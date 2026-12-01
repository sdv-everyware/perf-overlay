// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! The numbers as the screen shows them: three lines of text on a dark box, made of the same
//! display list entries harry makes of a design's nodes. No design holds them.

use crate::stats::Usage;
use display_list::{DisplayListAppearance, DisplayListEntry};
use har_types::Color;
use squoosh::drawable::bounds::Rect;
use squoosh::drawable::style::{Background, Style};
use squoosh::drawable::text::{TextAlign, TextAlignVertical};
use std::sync::Arc;

/// The numbers of one second.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Numbers {
    /// Frames the app sent to the display in the second; None: not counted yet.
    pub fps: Option<u32>,
    /// CPU time and memory.
    pub usage: Usage,
}

/// Where the box is and how its text is set.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    /// A font family the app loaded into the renderer.
    pub font_family: String,
    /// The text's size in pixels.
    pub font_size: f32,
    /// The box's left edge on the display, in pixels.
    pub x: f32,
    /// The box's top edge on the display, in pixels.
    pub y: f32,
}

/// The lines of the box.
pub const LINES: usize = 3;
/// The longest line the numbers can make ("mem 1023 MB  free 15.9 GB"), with one to spare.
const COLUMNS: f32 = 26.0;
/// A character's width as a part of the font's size: a monospaced face is 0.6, and the faces
/// with proportional digits are narrower.
const CHARACTER: f32 = 0.62;
/// A line's height as a part of the font's size.
const LINE: f32 = 1.35;
/// Between the box's edge and the text, as a part of the font's size.
const PADDING: f32 = 0.55;
/// The box's corners, as a part of the font's size.
const RADIUS: f32 = 0.4;

/// The three lines: the frames, the CPU time, the memory. A number that is not known is a dash.
pub fn lines(numbers: &Numbers) -> [String; LINES] {
    let percent = |value: Option<f32>| value.map_or("-".to_string(), |v| format!("{v:.0}%"));
    let memory = |megabytes: Option<f32>| match megabytes {
        None => "-".to_string(),
        Some(mb) if mb < 1023.5 => format!("{mb:.0} MB"),
        Some(mb) => format!("{:.1} GB", mb / 1024.0),
    };
    [
        numbers.fps.map_or("- fps".to_string(), |fps| format!("{fps} fps")),
        format!(
            "cpu {}  device {}",
            percent(numbers.usage.process_cpu),
            percent(numbers.usage.device_cpu)
        ),
        format!(
            "mem {}  free {}",
            memory(numbers.usage.resident_mb),
            memory(numbers.usage.available_mb)
        ),
    ]
}

/// The box's rectangle on the display.
pub fn area(layout: &Layout) -> Rect {
    let size = layout.font_size;
    Rect::new(
        layout.x,
        layout.y,
        (COLUMNS * CHARACTER + 2.0 * PADDING) * size,
        (LINES as f32 * LINE + 2.0 * PADDING) * size,
    )
}

/// The entries that draw the box and its lines, to be added after a frame's own: the last
/// entries of a display list are drawn on top. They take no touch: harry looks for a touch's
/// node among the named interactive entries only.
pub fn entries(lines: &[String; LINES], layout: &Layout) -> Vec<DisplayListEntry> {
    let size = layout.font_size;
    let area = area(layout);
    let entry = |bounds: Rect, appearance| DisplayListEntry {
        bounds,
        absolute_bounds: bounds,
        appearance,
        name: None,
        interactive: false,
    };

    // A style's default opacity is 0, "set to invisible in the design": harry draws neither a
    // box nor a text with it. The box hides what is under it: text that shows through makes
    // the numbers hard to read.
    let box_style = Arc::new(Style {
        background: vec![Background::Solid(Color { r: 0.1, g: 0.11, b: 0.13, a: 1.0 })],
        opacity: 1.0,
        ..Style::default()
    });
    let text_style = Arc::new(Style {
        text_color: Background::Solid(Color { r: 1.0, g: 1.0, b: 1.0, a: 1.0 }),
        font_family: Some(layout.font_family.clone()),
        font_size: size,
        font_weight: 400.0,
        opacity: 1.0,
        // unspecified is centred
        text_align: TextAlign::Left,
        text_align_vertical: TextAlignVertical::Center,
        ..Style::default()
    });

    let mut entries = Vec::with_capacity(1 + LINES);
    entries.push(entry(
        area,
        DisplayListAppearance::RoundedRect {
            rect: area,
            corner_radius: [RADIUS * size; 4],
            corner_smoothing: 0.0,
            style: box_style,
        },
    ));
    for (index, line) in lines.iter().enumerate() {
        let line_area = Rect::new(
            area.x + PADDING * size,
            area.y + (PADDING + index as f32 * LINE) * size,
            area.width - 2.0 * PADDING * size,
            LINE * size,
        );
        entries.push(entry(
            line_area,
            DisplayListAppearance::Text {
                area: line_area,
                text: line.clone(),
                style: text_style.clone(),
            },
        ));
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout() -> Layout {
        Layout { font_family: "A Face".to_string(), font_size: 20.0, x: 16.0, y: 16.0 }
    }

    fn known() -> Numbers {
        Numbers {
            fps: Some(58),
            usage: Usage {
                process_cpu: Some(34.4),
                device_cpu: Some(61.0),
                resident_mb: Some(212.3),
                available_mb: Some(1945.6),
            },
        }
    }

    #[test]
    fn the_lines_say_frames_cpu_and_memory() {
        assert_eq!(lines(&known()), ["58 fps", "cpu 34%  device 61%", "mem 212 MB  free 1.9 GB"]);
    }

    #[test]
    fn a_number_that_is_not_known_is_a_dash() {
        assert_eq!(lines(&Numbers::default()), ["- fps", "cpu -  device -", "mem -  free -"]);
    }

    #[test]
    fn the_longest_lines_fit_the_columns() {
        let most = Numbers {
            fps: Some(240),
            usage: Usage {
                process_cpu: Some(1600.0),
                device_cpu: Some(100.0),
                resident_mb: Some(1023.0),
                available_mb: Some(15.9 * 1024.0),
            },
        };
        let lines = lines(&most);
        assert_eq!(lines[2], "mem 1023 MB  free 15.9 GB");
        for line in &lines {
            assert!(line.len() as f32 <= COLUMNS, "{line:?} is longer than the box");
        }
    }

    #[test]
    fn the_entries_are_a_box_and_a_text_for_each_line() {
        let lines = lines(&known());
        let entries = entries(&lines, &layout());
        assert_eq!(entries.len(), 1 + LINES);
        let DisplayListAppearance::RoundedRect { rect, style, .. } = &entries[0].appearance else {
            panic!("the first entry is the box: {:?}", entries[0]);
        };
        assert_eq!(*rect, area(&layout()));
        assert_eq!(style.opacity, 1.0, "a box with the default opacity 0 is not drawn");
        let [Background::Solid(colour)] = &style.background[..] else {
            panic!("one solid fill: {:?}", style.background);
        };
        assert_eq!(colour.a, 1.0, "what is under the box does not show through the numbers");

        for (entry, line) in entries[1..].iter().zip(&lines) {
            let DisplayListAppearance::Text { area, text, style } = &entry.appearance else {
                panic!("a line is a text: {entry:?}");
            };
            assert_eq!(text, line);
            assert_eq!(style.font_family.as_deref(), Some("A Face"), "the app's font");
            assert_eq!(style.font_size, 20.0);
            assert_eq!(style.opacity, 1.0, "a text with the default opacity 0 is not drawn");
            assert!(matches!(style.text_color, Background::Solid(_)));
            assert_eq!(style.text_align, TextAlign::Left);
            assert!(
                area.x >= rect.x
                    && area.y >= rect.y
                    && area.x + area.width <= rect.x + rect.width
                    && area.y + area.height <= rect.y + rect.height,
                "the line {area:?} is inside the box {rect:?}"
            );
        }
    }

    #[test]
    fn the_lines_are_below_each_other() {
        let entries = entries(&lines(&known()), &layout());
        let tops: Vec<f32> = entries[1..].iter().map(|entry| entry.bounds.y).collect();
        let apart = |pair: &[f32]| (pair[1] - pair[0] - LINE * 20.0).abs() < 0.001;
        assert!(tops.windows(2).all(apart), "{tops:?}");
    }

    #[test]
    fn no_entry_takes_a_touch() {
        // harry finds a touch's node among the entries that are interactive and have a name
        let entries = entries(&lines(&known()), &layout());
        assert!(entries.iter().all(|entry| !entry.interactive && entry.name.is_none()));
    }

    #[test]
    fn the_box_follows_the_font_size() {
        let small = area(&layout());
        let big = area(&Layout { font_size: 40.0, ..layout() });
        assert!((big.width - 2.0 * small.width).abs() < 0.001, "{big:?} {small:?}");
        assert!((big.height - 2.0 * small.height).abs() < 0.001, "{big:?} {small:?}");
        assert_eq!((big.x, big.y), (small.x, small.y));
    }
}
