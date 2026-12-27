//! Text input with Chinese IME preedit, selection, clipboard, horizontal
//! scrolling and optional multi-line editing. Adapted from the GPUI 0.3.0
//! input example (Apache-2.0).

use std::ops::Range;

use gpui::{
    actions, div, fill, hsla, point, prelude::*, px, relative, rgb, rgba, size, Bounds, ClipboardItem,
    CursorStyle, Element, ElementId, ElementInputHandler, Entity, EntityInputHandler, FocusHandle,
    Focusable, GlobalElementId, Hsla, KeyBinding, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, Rgba, ShapedLine, SharedString, Style,
    TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::dp;

actions!(
    bot_launcher_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        SelectLeft,
        SelectRight,
        SelectAll,
        Home,
        End,
        Paste,
        Cut,
        Copy,
        InputSubmit,
        Newline,
        Up,
        Down,
    ]
);

pub const CURSOR_COLOR: Rgba = Rgba {
    r: 0.965,
    g: 0.741,
    b: 0.424,
    a: 1.0,
};
pub const SELECTION_COLOR: u32 = 0xf2b45a38;
const PLACEHOLDER_COLOR: Hsla = hsla(0.56, 0.16, 0.53, 1.0);

fn binding_set(ctx: &'static str) -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("backspace", Backspace, Some(ctx)),
        KeyBinding::new("delete", Delete, Some(ctx)),
        KeyBinding::new("left", Left, Some(ctx)),
        KeyBinding::new("right", Right, Some(ctx)),
        KeyBinding::new("shift-left", SelectLeft, Some(ctx)),
        KeyBinding::new("shift-right", SelectRight, Some(ctx)),
        KeyBinding::new("cmd-a", SelectAll, Some(ctx)),
        KeyBinding::new("cmd-v", Paste, Some(ctx)),
        KeyBinding::new("cmd-c", Copy, Some(ctx)),
        KeyBinding::new("cmd-x", Cut, Some(ctx)),
        KeyBinding::new("ctrl-a", SelectAll, Some(ctx)),
        KeyBinding::new("ctrl-v", Paste, Some(ctx)),
        KeyBinding::new("ctrl-c", Copy, Some(ctx)),
        KeyBinding::new("ctrl-x", Cut, Some(ctx)),
        KeyBinding::new("home", Home, Some(ctx)),
        KeyBinding::new("end", End, Some(ctx)),
    ]
}

pub fn bind_input_keys() -> Vec<KeyBinding> {
    let mut keys = binding_set("TextInput");
    keys.push(KeyBinding::new("enter", InputSubmit, Some("TextInput")));
    keys.push(KeyBinding::new(
        "ctrl-enter",
        InputSubmit,
        Some("TextInput"),
    ));
    keys.extend(binding_set("MultilineInput"));
    keys.push(KeyBinding::new("enter", Newline, Some("MultilineInput")));
    keys.push(KeyBinding::new(
        "ctrl-enter",
        InputSubmit,
        Some("MultilineInput"),
    ));
    keys.push(KeyBinding::new(
        "cmd-enter",
        InputSubmit,
        Some("MultilineInput"),
    ));
    keys.push(KeyBinding::new("up", Up, Some("MultilineInput")));
    keys.push(KeyBinding::new("down", Down, Some("MultilineInput")));
    keys.extend(binding_set("QuickInput"));
    keys.push(KeyBinding::new("enter", InputSubmit, Some("QuickInput")));
    keys.push(KeyBinding::new(
        "shift-enter",
        Newline,
        Some("QuickInput"),
    ));
    keys.push(KeyBinding::new(
        "ctrl-enter",
        InputSubmit,
        Some("QuickInput"),
    ));
    keys.push(KeyBinding::new(
        "cmd-enter",
        InputSubmit,
        Some("QuickInput"),
    ));
    keys.push(KeyBinding::new("up", Up, Some("QuickInput")));
    keys.push(KeyBinding::new("down", Down, Some("QuickInput")));
    keys
}

fn line_ranges(content: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut start = 0;
    for part in content.split('\n') {
        let end = start + part.len();
        ranges.push((start, end));
        start = end + 1;
    }
    ranges
}

fn line_col_at(content: &str, offset: usize) -> (usize, usize) {
    let offset = offset.min(content.len());
    let mut line = 0;
    let mut line_start = 0;
    for (idx, ch) in content.char_indices() {
        if idx >= offset {
            break;
        }
        if ch == '\n' {
            line += 1;
            line_start = idx + 1;
        }
    }
    (line, offset.saturating_sub(line_start))
}

fn clamp_char_boundary(text: &str, mut offset: usize) -> usize {
    offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

pub struct TextInput {
    focus_handle: FocusHandle,
    content: SharedString,
    placeholder: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_lines: Vec<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    last_line_height: Option<Pixels>,
    scroll_x: Pixels,
    scroll_line: usize,
    is_selecting: bool,
    multiline: bool,
    enter_submits: bool,
    max_lines: usize,
}

impl TextInput {
    pub fn new(
        placeholder: impl Into<SharedString>,
        initial: impl Into<String>,
        _window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) -> Self {
        let content: SharedString = initial.into().into();
        let len = content.len();
        Self {
            focus_handle: cx.focus_handle(),
            content,
            placeholder: placeholder.into(),
            selected_range: len..len,
            selection_reversed: false,
            marked_range: None,
            last_lines: Vec::new(),
            last_bounds: None,
            last_line_height: None,
            scroll_x: px(0.),
            scroll_line: 0,
            is_selecting: false,
            multiline: false,
            enter_submits: false,
            max_lines: 1,
        }
    }

    pub fn new_multiline(
        placeholder: impl Into<SharedString>,
        initial: impl Into<String>,
        max_lines: usize,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) -> Self {
        let mut input = Self::new(placeholder, initial, window, cx);
        input.multiline = true;
        input.max_lines = max_lines.max(1);
        input
    }

    pub fn value(this: &Entity<Self>, cx: &gpui::App) -> String {
        this.read(cx).content.to_string()
    }

    pub fn set_value(this: &Entity<Self>, text: impl Into<String>, cx: &mut gpui::App) {
        let text: SharedString = text.into().into();
        this.update(cx, |this, cx| {
            if this.content == text && this.marked_range.is_none() {
                return;
            }
            let len = text.len();
            this.content = text;
            this.selected_range = len..len;
            this.selection_reversed = false;
            this.marked_range = None;
            this.last_lines.clear();
            this.last_bounds = None;
            this.last_line_height = None;
            this.scroll_x = px(0.);
            this.scroll_line = 0;
            this.is_selecting = false;
            cx.notify();
        });
    }

    pub fn clear(this: &Entity<Self>, cx: &mut gpui::App) {
        Self::set_value(this, "", cx);
    }

    pub fn set_placeholder(
        this: &Entity<Self>,
        placeholder: impl Into<SharedString>,
        cx: &mut gpui::App,
    ) {
        let placeholder: SharedString = placeholder.into().into();
        this.update(cx, |this, cx| {
            if this.placeholder == placeholder {
                return;
            }
            this.placeholder = placeholder;
            this.last_lines.clear();
            this.last_bounds = None;
            this.last_line_height = None;
            cx.notify();
        });
    }

    pub fn set_enter_submits(&mut self, enabled: bool, cx: &mut gpui::Context<Self>) {
        if self.enter_submits != enabled {
            self.enter_submits = enabled;
            cx.notify();
        }
    }

    pub fn set_max_lines(&mut self, max_lines: usize, cx: &mut gpui::Context<Self>) {
        let max_lines = max_lines.max(1);
        if self.max_lines != max_lines {
            self.max_lines = max_lines;
            self.last_lines.clear();
            self.last_bounds = None;
            self.last_line_height = None;
            cx.notify();
        }
    }

    pub fn focus(this: &Entity<Self>, window: &mut Window, cx: &mut gpui::App) {
        let handle = this.read(cx).focus_handle.clone();
        window.focus(&handle, cx);
    }

    pub fn is_focused(this: &Entity<Self>, window: &Window, cx: &gpui::App) -> bool {
        this.read(cx).focus_handle.is_focused(window)
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut gpui::Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), window, cx);
        } else {
            self.move_to(self.selected_range.start, window, cx);
        }
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut gpui::Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), window, cx);
        } else {
            self.move_to(self.selected_range.end, window, cx);
        }
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut gpui::Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut gpui::Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut gpui::Context<Self>) {
        self.move_to(0, window, cx);
        self.select_to(self.content.len(), window, cx);
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut gpui::Context<Self>) {
        let (line, _) = line_col_at(&self.content, self.cursor_offset());
        let start = line_ranges(&self.content)
            .get(line)
            .map(|range| range.0)
            .unwrap_or(0);
        self.move_to(start, window, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut gpui::Context<Self>) {
        let (line, _) = line_col_at(&self.content, self.cursor_offset());
        let end = line_ranges(&self.content)
            .get(line)
            .map(|range| range.1)
            .unwrap_or(self.content.len());
        self.move_to(end, window, cx);
    }

    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut gpui::Context<Self>) {
        if self.multiline {
            self.replace_text_in_range(None, "\n", window, cx);
        }
    }

    fn up(&mut self, _: &Up, window: &mut Window, cx: &mut gpui::Context<Self>) {
        self.move_vertical(-1, window, cx);
    }

    fn down(&mut self, _: &Down, window: &mut Window, cx: &mut gpui::Context<Self>) {
        self.move_vertical(1, window, cx);
    }

    fn move_vertical(&mut self, delta: isize, window: &mut Window, cx: &mut gpui::Context<Self>) {
        if !self.multiline {
            return;
        }
        let content = self.content.to_string();
        let ranges = line_ranges(&content);
        if ranges.is_empty() {
            return;
        }
        let (line, col) = line_col_at(&content, self.cursor_offset());
        let target = (line as isize + delta).clamp(0, ranges.len() as isize - 1) as usize;
        if target == line {
            return;
        }
        let target_text = &content[ranges[target].0..ranges[target].1];
        let new_col = if self.last_lines.len() == ranges.len() {
            let current_shape = &self.last_lines[line.min(self.last_lines.len() - 1)];
            let x = current_shape.x_for_index(col.min(current_shape.text.len()));
            self.last_lines[target]
                .closest_index_for_x(x)
                .min(target_text.len())
        } else {
            clamp_char_boundary(target_text, col)
        };
        self.move_to(ranges[target].0 + new_col, window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut gpui::Context<Self>) {
        if self.marked_range.is_some() {
            return;
        }
        if self.selected_range.is_empty() {
            let prev = self.previous_boundary(self.cursor_offset());
            if self.cursor_offset() == prev {
                return;
            }
            self.select_to(prev, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut gpui::Context<Self>) {
        if self.marked_range.is_some() {
            return;
        }
        if self.selected_range.is_empty() {
            let next = self.next_boundary(self.cursor_offset());
            if self.cursor_offset() == next {
                return;
            }
            self.select_to(next, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        window.request_virtual_keyboard();
        self.is_selecting = true;
        if event.modifiers.shift {
            self.select_to(self.index_for_mouse_position(event.position), window, cx);
        } else {
            self.move_to(self.index_for_mouse_position(event.position), window, cx);
        }
    }

    fn on_mouse_up(
        &mut self,
        _: &MouseUpEvent,
        _window: &mut Window,
        _cx: &mut gpui::Context<Self>,
    ) {
        self.is_selecting = false;
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), window, cx);
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut gpui::Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
            let clean = if self.multiline {
                normalized
            } else {
                normalized.replace('\n', " ")
            };
            let truncated: String = clean.chars().take(32_000).collect();
            self.replace_text_in_range(None, &truncated, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut gpui::Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
        } else {
            let _ = crate::selectable_text::copy_active_selection(cx);
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut gpui::Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut gpui::Context<Self>) {
        let offset = clamp_char_boundary(&self.content, offset);
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() {
            return 0;
        }
        let (Some(bounds), Some(line_height)) =
            (self.last_bounds.as_ref(), self.last_line_height.as_ref())
        else {
            return self.content.len();
        };
        if self.last_lines.is_empty() {
            return self.content.len();
        }
        if position.y < bounds.top() {
            return 0;
        }
        if position.y > bounds.bottom() {
            return self.content.len();
        }
        let relative_y = position.y - bounds.top() + *line_height * self.scroll_line;
        let line_index = ((relative_y / *line_height).floor() as isize)
            .clamp(0, self.last_lines.len() as isize - 1) as usize;
        let line = &self.last_lines[line_index];
        let local = line.closest_index_for_x(position.x - bounds.left() + self.scroll_x);
        let ranges = line_ranges(&self.content);
        let (start, end) = ranges.get(line_index).copied().unwrap_or((0, self.content.len()));
        let max_local = end.saturating_sub(start);
        start + local.min(max_local)
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut gpui::Context<Self>) {
        let offset = clamp_char_boundary(&self.content, offset);
        if self.selection_reversed {
            self.selected_range.start = offset;
        } else {
            self.selected_range.end = offset;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;
        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }
        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;
        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }
        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut gpui::Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut gpui::Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) {
        self.selected_range = self.range_from_utf16(&range_utf16);
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut gpui::Context<Self>,
    ) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut gpui::Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        if range.end > self.content.len()
            || range.start > range.end
            || !self.content.is_char_boundary(range.start)
            || !self.content.is_char_boundary(range.end)
        {
            return;
        }
        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..]).into();
        self.selected_range = range.start + new_text.len()..range.start + new_text.len();
        self.selection_reversed = false;
        self.marked_range.take();
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        if range.end > self.content.len()
            || range.start > range.end
            || !self.content.is_char_boundary(range.start)
            || !self.content.is_char_boundary(range.end)
        {
            return;
        }
        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..]).into();
        if !new_text.is_empty() {
            self.marked_range = Some(range.start..range.start + new_text.len());
        } else {
            self.marked_range = None;
        }
        let insertion_start_utf16 = self.offset_to_utf16(range.start);
        let inserted_length_utf16 = new_text.encode_utf16().count();
        self.selected_range = new_selected_range_utf16
            .map(|selected| {
                self.range_from_utf16(
                    &(insertion_start_utf16 + selected.start.min(inserted_length_utf16)
                        ..insertion_start_utf16 + selected.end.min(inserted_length_utf16)),
                )
            })
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        self.selection_reversed = false;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut gpui::Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let line_height = self.last_line_height?;
        if self.last_lines.is_empty() {
            return None;
        }
        let range = self.range_from_utf16(&range_utf16);
        let content = self.content.to_string();
        let (start_line, start_col) = line_col_at(&content, range.start);
        let (end_line, end_col) = line_col_at(&content, range.end);
        let line_index = start_line.min(self.last_lines.len() - 1);
        let line = &self.last_lines[line_index];
        let y = bounds.top()
            + line_height * (line_index as isize - self.scroll_line as isize) as f32;
        let x1 = bounds.left() + line.x_for_index(start_col.min(line.text.len())) - self.scroll_x;
        let x2 = if end_line == line_index {
            bounds.left() + line.x_for_index(end_col.min(line.text.len())) - self.scroll_x
        } else {
            x1
        };
        let x2 = if x2 < x1 { x1 } else { x2 };
        Some(Bounds::from_corners(
            point(x1, y),
            point(x2, y + line_height),
        ))
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        self.bounds_for_range(range_utf16, bounds, window, cx)
            .into_iter()
            .collect()
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut gpui::Context<Self>,
    ) -> Option<usize> {
        let utf8_index = self.index_for_mouse_position(point);
        Some(self.offset_to_utf16(utf8_index))
    }
}

struct TextElement {
    input: Entity<TextInput>,
}

struct PrepaintState {
    lines: Vec<ShapedLine>,
    cursor: Option<PaintQuad>,
    selections: Vec<PaintQuad>,
    scroll_x: Pixels,
    scroll_line: usize,
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let max_lines = self.input.read(cx).max_lines.max(1);
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = (window.line_height() * max_lines).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let content = input.content.clone();
        let placeholder = input.placeholder.clone();
        let selected_range = input.selected_range.clone();
        let cursor = input.cursor_offset();
        let marked_range = input.marked_range.clone();
        let old_scroll_x = input.scroll_x;
        let old_scroll_line = input.scroll_line;
        let max_lines = input.max_lines.max(1);
        let style = window.text_style();
        let line_height = window.line_height();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let visible_lines = visible_line_count(bounds, line_height, max_lines);

        let is_placeholder = content.is_empty();
        let content_str = content.to_string();
        let ranges = line_ranges(&content_str);
        let source_lines: Vec<&str> = if is_placeholder {
            vec![placeholder.as_ref()]
        } else {
            content_str.split('\n').collect()
        };
        let text_color = if is_placeholder {
            PLACEHOLDER_COLOR
        } else {
            style.color
        };

        let lines: Vec<ShapedLine> = source_lines
            .iter()
            .enumerate()
            .map(|(index, line_text)| {
                let shared: SharedString = (*line_text).to_string().into();
                let len = line_text.len();
                let base_run = TextRun {
                    len: 0,
                    font: style.font(),
                    color: text_color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let local_mark = if is_placeholder {
                    None
                } else {
                    let (line_start, line_end) = ranges
                        .get(index)
                        .copied()
                        .unwrap_or((0, content_str.len()));
                    marked_range.as_ref().and_then(|marked| {
                        let start = marked.start.max(line_start).min(line_end) - line_start;
                        let end = marked.end.max(line_start).min(line_end) - line_start;
                        (end > start).then_some(start..end)
                    })
                };
                let runs: Vec<TextRun> = if let Some(local_mark) = local_mark {
                    [
                        TextRun {
                            len: local_mark.start,
                            ..base_run.clone()
                        },
                        TextRun {
                            len: local_mark.end.saturating_sub(local_mark.start),
                            underline: Some(UnderlineStyle {
                                color: Some(text_color),
                                thickness: px(1.0),
                                wavy: false,
                            }),
                            ..base_run.clone()
                        },
                        TextRun {
                            len: len.saturating_sub(local_mark.end),
                            ..base_run
                        },
                    ]
                    .into_iter()
                    .filter(|run| run.len > 0)
                    .collect()
                } else {
                    vec![TextRun { len, ..base_run }]
                };
                window
                    .text_system()
                    .shape_line(shared, font_size, &runs, None)
            })
            .collect();

        let (cursor_line, cursor_col) =
            line_col_at(&content_str, if is_placeholder { 0 } else { cursor });
        let cursor_line = cursor_line.min(lines.len().saturating_sub(1));

        let mut scroll_line = old_scroll_line
            .min(lines.len().saturating_sub(visible_lines.max(1)));
        if cursor_line < scroll_line {
            scroll_line = cursor_line;
        }
        if cursor_line >= scroll_line + visible_lines {
            scroll_line = cursor_line + 1 - visible_lines;
        }
        let max_scroll_line = lines.len().saturating_sub(visible_lines);
        scroll_line = scroll_line.min(max_scroll_line);

        let cursor_x_pos = lines[cursor_line].x_for_index(cursor_col);
        let visible_width = bounds.size.width;
        let mut scroll_x = old_scroll_x;
        if is_placeholder {
            scroll_x = px(0.);
        } else {
            if cursor_x_pos - scroll_x > visible_width - px(8.) {
                scroll_x = cursor_x_pos - visible_width + px(8.);
            }
            if cursor_x_pos < scroll_x + px(2.) {
                scroll_x = cursor_x_pos - px(2.);
            }
            let max_line_width = lines
                .iter()
                .map(|line| line.width())
                .fold(px(0.), |acc, width| if width > acc { width } else { acc });
            let max_scroll = (max_line_width - visible_width + px(6.)).max(px(0.));
            scroll_x = scroll_x.max(px(0.)).min(max_scroll);
        }

        let shifted_x = |x: Pixels| bounds.left() + x - scroll_x;
        let mut selections = Vec::new();
        if !selected_range.is_empty() && !is_placeholder {
            let sel_start = selected_range.start.min(content_str.len());
            let sel_end = selected_range.end.min(content_str.len());
            let first_visible = scroll_line;
            let last_visible = (scroll_line + visible_lines).min(lines.len());
            for (index, (line_start, line_end)) in ranges.iter().enumerate() {
                if index < first_visible || index >= last_visible {
                    continue;
                }
                let start = sel_start.max(*line_start).min(*line_end) - *line_start;
                let end = sel_end.max(*line_start).min(*line_end) - *line_start;
                if end <= start {
                    continue;
                }
                let line = &lines[index];
                let y = bounds.top()
                    + line_height * (index as isize - scroll_line as isize) as f32;
                let x1 = shifted_x(line.x_for_index(start));
                let x2 = shifted_x(line.x_for_index(end));
                let x2 = if x2 < x1 { x1 } else { x2 };
                selections.push(fill(
                    Bounds::from_corners(point(x1, y), point(x2, y + line_height)),
                    rgba(SELECTION_COLOR),
                ));
            }
        }

        let cursor_quad = if selected_range.is_empty()
            && cursor_line >= scroll_line
            && cursor_line < scroll_line + visible_lines
        {
            let y = bounds.top()
                + line_height * (cursor_line as isize - scroll_line as isize) as f32;
            Some(fill(
                Bounds::new(
                    point(shifted_x(cursor_x_pos), y),
                    size(px(2.), line_height),
                ),
                CURSOR_COLOR,
            ))
        } else {
            None
        };

        PrepaintState {
            lines,
            cursor: cursor_quad,
            selections,
            scroll_x,
            scroll_line,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut gpui::App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        for selection in prepaint.selections.drain(..) {
            window.paint_quad(selection);
        }
        let line_height = window.line_height();
        let visible_lines = visible_line_count(
            bounds,
            line_height,
            self.input.read(cx).max_lines.max(1),
        );
        let scroll_x = prepaint.scroll_x;
        let scroll_line = prepaint.scroll_line;
        let first = scroll_line;
        let last = (scroll_line + visible_lines).min(prepaint.lines.len());
        for index in first..last {
            let origin = point(
                bounds.left() - scroll_x,
                bounds.top() + line_height * (index - scroll_line),
            );
            prepaint.lines[index]
                .paint(
                    origin,
                    line_height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                )
                .ok();
        }
        if focus_handle.is_focused(window) {
            if let Some(cursor) = prepaint.cursor.take() {
                window.paint_quad(cursor);
            }
        }
        let lines = std::mem::take(&mut prepaint.lines);
        self.input.update(cx, |input, _cx| {
            input.last_lines = lines;
            input.last_bounds = Some(bounds);
            input.last_line_height = Some(line_height);
            input.scroll_x = scroll_x;
            input.scroll_line = scroll_line;
        });
    }
}

fn visible_line_count(bounds: Bounds<Pixels>, line_height: Pixels, max_lines: usize) -> usize {
    if max_lines <= 1 {
        return 1;
    }
    let count = (bounds.size.height / line_height).floor() as usize;
    count.clamp(1, max_lines)
}

impl Render for TextInput {
    fn render(&mut self, _window: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let key_context = if self.multiline {
            if self.enter_submits {
                "QuickInput"
            } else {
                "MultilineInput"
            }
        } else {
            "TextInput"
        };
        let content_height = if self.multiline {
            dp(20. * self.max_lines as f32 + 2.)
        } else {
            dp(22.)
        };
        div()
            .flex()
            .w_full()
            .key_context(key_context)
            .track_focus(&self.focus_handle(cx))
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .line_height(dp(20.))
            .text_size(dp(14.))
            .text_color(rgb(0xe7edf5))
            .child(
                div()
                    .w_full()
                    .h(content_height)
                    .overflow_hidden()
                    .child(TextElement { input: cx.entity() }),
            )
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
