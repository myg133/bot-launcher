use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};

use gpui::{
    fill, point, px, rgba, size, App, Bounds, ClipboardItem, DispatchPhase, Element, ElementId,
    GlobalElementId, Hitbox, HitboxBehavior, InspectorElementId, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, SharedString,
    StyledText, Window,
};

use crate::input::SELECTION_COLOR;

#[derive(Default)]
struct SelectionInner {
    selected: Option<Range<usize>>,
    anchor: Option<usize>,
    dragging: bool,
    text_len: usize,
}

type SharedSelection = Rc<RefCell<SelectionInner>>;

fn active_owner() -> &'static Mutex<Option<String>> {
    static OWNER: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    OWNER.get_or_init(|| Mutex::new(None))
}

fn active_copy() -> &'static Mutex<Option<String>> {
    static COPY: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    COPY.get_or_init(|| Mutex::new(None))
}

fn set_active_copy(text: Option<String>) {
    if let Ok(mut copy) = active_copy().lock() {
        *copy = text;
    }
}

pub(crate) fn copy_active_selection(cx: &mut App) -> bool {
    let selected = active_copy()
        .lock()
        .ok()
        .and_then(|copy| copy.clone());
    let Some(text) = selected else {
        return false;
    };
    cx.write_to_clipboard(ClipboardItem::new_string(text));
    true
}

fn clamp_index(text: &str, index: usize) -> usize {
    let mut index = index.min(text.len());
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn index_at(layout: &gpui::TextLayout, text: &str, position: Point<Pixels>) -> usize {
    let raw = match layout.index_for_position(position) {
        Ok(index) | Err(index) => index,
    };
    clamp_index(text, raw)
}

fn normalized_range(anchor: usize, current: usize) -> Range<usize> {
    if anchor <= current {
        anchor..current
    } else {
        current..anchor
    }
}

fn selection_quads(layout: &gpui::TextLayout, text: &str, range: Range<usize>) -> Vec<PaintQuad> {
    let start = clamp_index(text, range.start);
    let end = clamp_index(text, range.end);
    if start >= end {
        return Vec::new();
    }
    let line_height = layout.line_height();
    let mut lines: Vec<(Pixels, Pixels, Pixels)> = Vec::new();
    for index in start..=end {
        if !text.is_char_boundary(index) {
            continue;
        }
        let Some(position) = layout.position_for_index(index) else {
            continue;
        };
        if let Some(last) = lines.last_mut() {
            if last.0 == position.y {
                if position.x < last.1 {
                    last.1 = position.x;
                }
                if position.x > last.2 {
                    last.2 = position.x;
                }
                continue;
            }
        }
        lines.push((position.y, position.x, position.x));
    }
    lines
        .into_iter()
        .filter_map(|(y, x1, x2)| {
            let width = x2 - x1;
            if width <= px(0.) {
                return None;
            }
            Some(fill(
                Bounds::new(point(x1, y), size(width, line_height)),
                rgba(SELECTION_COLOR),
            ))
        })
        .collect()
}

pub(crate) struct SelectableText {
    key: String,
    id: ElementId,
    text: SharedString,
    styled: StyledText,
}

impl SelectableText {
    pub(crate) fn new(key: impl Into<String>, text: impl Into<SharedString>) -> Self {
        let key = key.into();
        let text = text.into();
        Self {
            id: ElementId::Name(key.clone().into()),
            styled: StyledText::new(text.clone()),
            key,
            text,
        }
    }
}

impl Element for SelectableText {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.styled
            .request_layout(None, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.styled
            .prepaint(None, inspector_id, bounds, request_layout, window, cx);
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let key = self.key.clone();
        let text = self.text.clone();
        let text_layout = self.styled.layout().clone();
        let text_len = text.len();
        let styled = &mut self.styled;
        let hitbox = hitbox.clone();
        let global_id = global_id.expect("SelectableText requires an element id");

        window.with_element_state::<SharedSelection, _>(global_id, |state, window| {
            let shared = state.unwrap_or_default();
            {
                let mut inner = shared.borrow_mut();
                if inner.text_len != text_len {
                    inner.text_len = text_len;
                    inner.selected = None;
                    inner.anchor = None;
                    inner.dragging = false;
                }
            }
            let is_owner = active_owner()
                .lock()
                .map(|owner| owner.as_deref() == Some(key.as_str()))
                .unwrap_or(false);
            if !is_owner {
                let mut inner = shared.borrow_mut();
                inner.selected = None;
                inner.anchor = None;
                inner.dragging = false;
            }

            if let Some(range) = shared.borrow().selected.clone() {
                for quad in selection_quads(&text_layout, &text, range) {
                    window.paint_quad(quad);
                }
            }

            {
                let state = shared.clone();
                let key = key.clone();
                let text = text.clone();
                let layout = text_layout.clone();
                let hitbox = hitbox.clone();
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble
                        || event.button != MouseButton::Left
                        || !hitbox.is_hovered(window)
                    {
                        return;
                    }
                    let index = index_at(&layout, &text, event.position);
                    if let Ok(mut owner) = active_owner().lock() {
                        *owner = Some(key.clone());
                    }
                    {
                        let mut inner = state.borrow_mut();
                        inner.text_len = text.len();
                        inner.anchor = Some(index);
                        inner.selected = Some(index..index);
                        inner.dragging = true;
                    }
                    set_active_copy(None);
                    let _ = cx;
                    window.refresh();
                });
            }

            {
                let state = shared.clone();
                let text = text.clone();
                let layout = text_layout.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
                    if phase != DispatchPhase::Bubble || !event.dragging() {
                        return;
                    }
                    let mut inner = state.borrow_mut();
                    let Some(anchor) = inner.anchor else {
                        return;
                    };
                    let current = index_at(&layout, &text, event.position);
                    let range = normalized_range(anchor, current);
                    let copy = (range.start < range.end)
                        .then(|| text[range.clone()].to_string());
                    inner.selected = Some(range);
                    drop(inner);
                    set_active_copy(copy);
                    window.refresh();
                });
            }

            {
                let state = shared.clone();
                let key = key.clone();
                let text = text.clone();
                let layout = text_layout.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                        return;
                    }
                    let mut inner = state.borrow_mut();
                    if !inner.dragging {
                        return;
                    }
                    if let Some(anchor) = inner.anchor {
                        let current = index_at(&layout, &text, event.position);
                        inner.selected = Some(normalized_range(anchor, current));
                    }
                    inner.dragging = false;
                    inner.anchor = None;
                    let copy = inner.selected.clone().filter(|range| {
                        range.start < range.end && text.is_char_boundary(range.start) && text.is_char_boundary(range.end)
                    });
                    drop(inner);
                    if let Some(range) = copy {
                        let selected = text[range].to_string();
                        set_active_copy(Some(selected.clone()));
                        if active_owner()
                            .lock()
                            .map(|owner| owner.as_deref() == Some(key.as_str()))
                            .unwrap_or(false)
                        {
                            cx.write_to_clipboard(ClipboardItem::new_string(selected));
                        }
                    } else {
                        set_active_copy(None);
                    }
                    window.refresh();
                });
            }

            styled.paint(None, inspector_id, bounds, &mut (), &mut (), window, cx);
            ((), shared)
        });
    }
}

pub(crate) fn selectable_text(
    key: impl Into<String>,
    text: impl Into<SharedString>,
) -> SelectableText {
    SelectableText::new(key, text)
}
