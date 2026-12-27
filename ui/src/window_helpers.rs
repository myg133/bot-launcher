use super::*;

#[cfg(target_os = "linux")]
fn visible_window_id(class: &str) -> Option<u32> {
    let output = std::process::Command::new("xdotool")
        .args(["search", "--onlyvisible", "--class", class])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .and_then(|line| line.parse::<u32>().ok())
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy)]
struct ResizeSides {
    left: bool,
    right: bool,
    top: bool,
    bottom: bool,
}

#[cfg(target_os = "linux")]
fn resize_sides(edge: ResizeEdge) -> ResizeSides {
    match edge {
        ResizeEdge::TopLeft => ResizeSides {
            left: true,
            right: false,
            top: true,
            bottom: false,
        },
        ResizeEdge::Top => ResizeSides {
            left: false,
            right: false,
            top: true,
            bottom: false,
        },
        ResizeEdge::TopRight => ResizeSides {
            left: false,
            right: true,
            top: true,
            bottom: false,
        },
        ResizeEdge::Right => ResizeSides {
            left: false,
            right: true,
            top: false,
            bottom: false,
        },
        ResizeEdge::BottomRight => ResizeSides {
            left: false,
            right: true,
            top: false,
            bottom: true,
        },
        ResizeEdge::Bottom => ResizeSides {
            left: false,
            right: false,
            top: false,
            bottom: true,
        },
        ResizeEdge::BottomLeft => ResizeSides {
            left: true,
            right: false,
            top: false,
            bottom: true,
        },
        ResizeEdge::Left => ResizeSides {
            left: true,
            right: false,
            top: false,
            bottom: false,
        },
    }
}

#[cfg(target_os = "linux")]
fn apply_window_drag(class: &str, sides: Option<ResizeSides>) {
    let Some(window_id) = visible_window_id(class) else {
        return;
    };
    let _ = std::thread::Builder::new()
        .name("bot-launcher-window-drag".into())
        .spawn(move || {
            use x11rb::connection::Connection;
            use x11rb::protocol::xproto::{ConfigureWindowAux, ConnectionExt, KeyButMask};

            let Ok((connection, screen)) = x11rb::connect(None) else {
                return;
            };
            let root = connection.setup().roots[screen].root;
            let button_down = |mask: KeyButMask| {
                u16::from(mask) & u16::from(KeyButMask::BUTTON1) != 0
            };
            let Some(pointer) = connection
                .query_pointer(root)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
            else {
                return;
            };
            if !button_down(pointer.mask) {
                return;
            }
            let Some(geometry) = connection
                .get_geometry(window_id)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
            else {
                return;
            };
            let Some(position) = connection
                .translate_coordinates(window_id, root, 0, 0)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
            else {
                return;
            };
            let start_x = i32::from(position.dst_x);
            let start_y = i32::from(position.dst_y);
            let start_w = i32::from(geometry.width);
            let start_h = i32::from(geometry.height);
            let start_pointer_x = i32::from(pointer.root_x);
            let start_pointer_y = i32::from(pointer.root_y);
            let mut last = (start_x, start_y, start_w, start_h);
            loop {
                std::thread::sleep(std::time::Duration::from_millis(8));
                let Some(pointer) = connection
                    .query_pointer(root)
                    .ok()
                    .and_then(|cookie| cookie.reply().ok())
                else {
                    break;
                };
                if !button_down(pointer.mask) {
                    break;
                }
                let dx = i32::from(pointer.root_x) - start_pointer_x;
                let dy = i32::from(pointer.root_y) - start_pointer_y;
                let next = if let Some(sides) = sides {
                    const MIN_W: i32 = 360;
                    const MIN_H: i32 = 240;
                    const MAX_W: i32 = 2400;
                    const MAX_H: i32 = 1600;
                    let mut x = start_x;
                    let mut y = start_y;
                    let mut width = start_w;
                    let mut height = start_h;
                    if sides.left {
                        x = start_x + dx;
                        width = start_w - dx;
                    } else if sides.right {
                        width = start_w + dx;
                    }
                    if sides.top {
                        y = start_y + dy;
                        height = start_h - dy;
                    } else if sides.bottom {
                        height = start_h + dy;
                    }
                    if width < MIN_W {
                        if sides.left {
                            x = start_x + start_w - MIN_W;
                        }
                        width = MIN_W;
                    }
                    if width > MAX_W {
                        if sides.left {
                            x = start_x + start_w - MAX_W;
                        }
                        width = MAX_W;
                    }
                    if height < MIN_H {
                        if sides.top {
                            y = start_y + start_h - MIN_H;
                        }
                        height = MIN_H;
                    }
                    if height > MAX_H {
                        if sides.top {
                            y = start_y + start_h - MAX_H;
                        }
                        height = MAX_H;
                    }
                    (x, y, width, height)
                } else {
                    (start_x + dx, start_y + dy, start_w, start_h)
                };
                if next == last {
                    continue;
                }
                let aux = if sides.is_some() {
                    ConfigureWindowAux::new()
                        .x(next.0)
                        .y(next.1)
                        .width(next.2 as u32)
                        .height(next.3 as u32)
                } else {
                    ConfigureWindowAux::new().x(next.0).y(next.1)
                };
                if connection.configure_window(window_id, &aux).is_err() {
                    break;
                }
                if connection.flush().is_err() {
                    break;
                }
                last = next;
            }
        });
}

pub(crate) fn begin_window_move(window: &mut Window) {
    #[cfg(target_os = "linux")]
    {
        let _ = window;
        apply_window_drag("^bot-launcher-ui$", None);
    }
    #[cfg(not(target_os = "linux"))]
    {
        window.start_window_move();
    }
}

pub(crate) fn begin_pet_move(window: &mut Window) {
    #[cfg(target_os = "linux")]
    {
        let _ = window;
        apply_window_drag("^bot-launcher-pet$", None);
    }
    #[cfg(not(target_os = "linux"))]
    {
        window.start_window_move();
    }
}

pub(crate) fn begin_window_resize(window: &mut Window, edge: ResizeEdge) {
    #[cfg(target_os = "linux")]
    {
        let _ = window;
        apply_window_drag("^bot-launcher-ui$", Some(resize_sides(edge)));
    }
    #[cfg(not(target_os = "linux"))]
    {
        window.start_window_resize(edge);
    }
}

pub(crate) fn resize_handle(
    id: &'static str,
    edge: ResizeEdge,
    cursor: CursorStyle,
) -> Stateful<Div> {
    div()
        .id(id)
        .absolute()
        .cursor(cursor)
        .on_mouse_down(MouseButton::Left, move |_, window, _| {
            begin_window_resize(window, edge);
        })
}
