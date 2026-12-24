use crate::backend::Backend;
use sdl2::event::Event;
use sdl2::keyboard::Keycode;
use sdl2::mouse::MouseButton;
use sdl2::pixels::Color;
use sdl2::rect::Rect;
use sdl2::render::{Canvas, Texture, TextureCreator};
use sdl2::ttf::Font;
use sdl2::video::{Window, WindowContext};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const SCREEN_W: u32 = 320;
const SCREEN_H: u32 = 170;
const VOLUME_POLL: Duration = Duration::from_secs(2);

type SharedVolume = Arc<Mutex<Option<u32>>>;

pub fn run(backend: Backend, term: Arc<AtomicBool>) -> Result<(), String> {
    let sdl = sdl2::init()?;
    let video = sdl.video()?;
    let ttf = sdl2::ttf::init().map_err(|e| e.to_string())?;

    let mut window = video
        .window("CardputerZero BT Speaker", SCREEN_W, SCREEN_H)
        .position_centered()
        .build()
        .map_err(|e| e.to_string())?;

    if std::env::var("BT_SPEAKER_FULLSCREEN").ok().as_deref() == Some("1") {
        let _ = window.set_fullscreen(sdl2::video::FullscreenType::Desktop);
    }

    let mut canvas = window.into_canvas().build().map_err(|e| e.to_string())?;
    // Draw in 320x170 coordinates whatever the real display size is; SDL also
    // maps mouse coordinates back to this space.
    canvas.set_logical_size(SCREEN_W, SCREEN_H).map_err(|e| e.to_string())?;
    let texture_creator = canvas.texture_creator();
    let mut event_pump = sdl.event_pump()?;

    let font_path = find_font().ok_or("No TTF font found. Set BT_SPEAKER_FONT or install DejaVu fonts.")?;
    let fonts = Fonts {
        title: ttf.load_font(&font_path, 20)?,
        button: ttf.load_font(&font_path, 28)?,
        status: ttf.load_font(&font_path, 14)?,
        small: ttf.load_font(&font_path, 12)?,
    };
    let mut text = TextCache::new(&texture_creator);

    let busy = Arc::new(AtomicBool::new(false));
    let volume: SharedVolume = Arc::new(Mutex::new(None));
    let stop_poll = Arc::new(AtomicBool::new(false));
    let poll_thread = spawn_volume_poller(backend.clone(), volume.clone(), busy.clone(), stop_poll.clone());

    let mut focus_idx: usize = 0;
    let buttons = [
        Button::new(Rect::new(28, 50, 120, 48), "ON"),
        Button::new(Rect::new(172, 50, 120, 48), "OFF"),
        Button::new(Rect::new(28, 104, 56, 30), "VOL-"),
        Button::new(Rect::new(236, 104, 56, 30), "VOL+"),
    ];

    let result = (|| -> Result<(), String> {
        'running: loop {
            if term.load(Ordering::Relaxed) {
                break 'running;
            }
            for event in event_pump.poll_iter() {
                match event {
                    Event::Quit { .. } => break 'running,
                    Event::KeyDown { keycode: Some(key), .. } => match key {
                        Keycode::Escape | Keycode::Q => break 'running,
                        Keycode::Tab | Keycode::Right | Keycode::Down => {
                            focus_idx = (focus_idx + 1) % buttons.len();
                        }
                        Keycode::Left | Keycode::Up => {
                            focus_idx = (focus_idx + buttons.len() - 1) % buttons.len();
                        }
                        Keycode::Return | Keycode::KpEnter | Keycode::Space => {
                            trigger_action(&backend, &busy, &volume, focus_idx);
                        }
                        Keycode::Minus | Keycode::KpMinus | Keycode::Underscore => {
                            trigger_action(&backend, &busy, &volume, 2);
                        }
                        Keycode::Equals | Keycode::Plus | Keycode::KpPlus => {
                            trigger_action(&backend, &busy, &volume, 3);
                        }
                        _ => {}
                    },
                    Event::MouseButtonDown { mouse_btn: MouseButton::Left, x, y, .. } => {
                        if let Some(i) = buttons.iter().position(|b| b.rect.contains_point((x, y))) {
                            focus_idx = i;
                            trigger_action(&backend, &busy, &volume, i);
                        }
                    }
                    _ => {}
                }
            }

            draw(&mut canvas, &mut text, &fonts, &backend, &busy, &volume, &buttons, focus_idx)?;
            canvas.present();
            thread::sleep(Duration::from_millis(33));
        }
        Ok(())
    })();

    stop_poll.store(true, Ordering::Relaxed);
    let _ = poll_thread.join();
    result
}

/// Reads the volume off the UI thread: the audio tools can take seconds.
fn spawn_volume_poller(
    backend: Backend,
    volume: SharedVolume,
    busy: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            let v = backend.get_volume();
            // A running action writes its own, newer value.
            if !busy.load(Ordering::SeqCst) {
                if let Ok(mut guard) = volume.lock() {
                    *guard = v;
                }
            }
            let mut waited = Duration::ZERO;
            while waited < VOLUME_POLL && !stop.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(100));
                waited += Duration::from_millis(100);
            }
        }
    })
}

struct Fonts<'ttf> {
    title: Font<'ttf, 'static>,
    button: Font<'ttf, 'static>,
    status: Font<'ttf, 'static>,
    small: Font<'ttf, 'static>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum FontId {
    Title,
    Button,
    Status,
    Small,
}

impl<'ttf> Fonts<'ttf> {
    fn get(&self, id: FontId) -> &Font<'ttf, 'static> {
        match id {
            FontId::Title => &self.title,
            FontId::Button => &self.button,
            FontId::Status => &self.status,
            FontId::Small => &self.small,
        }
    }
}

/// Rendered text textures, reused across frames instead of re-rendered 30x a second.
struct TextCache<'a> {
    creator: &'a TextureCreator<WindowContext>,
    map: HashMap<(FontId, u32, String), Texture<'a>>,
}

impl<'a> TextCache<'a> {
    const MAX_ENTRIES: usize = 64;

    fn new(creator: &'a TextureCreator<WindowContext>) -> Self {
        Self { creator, map: HashMap::new() }
    }

    fn get(&mut self, fonts: &Fonts, font: FontId, text: &str, color: Color) -> Result<&Texture<'a>, String> {
        let key = (font, u32::from_be_bytes([color.r, color.g, color.b, color.a]), text.to_string());
        if !self.map.contains_key(&key) {
            if self.map.len() >= Self::MAX_ENTRIES {
                self.map.clear();
            }
            let surface = fonts.get(font).render(text).blended(color).map_err(|e| e.to_string())?;
            let texture = self.creator.create_texture_from_surface(&surface).map_err(|e| e.to_string())?;
            self.map.insert(key.clone(), texture);
        }
        Ok(&self.map[&key])
    }
}

struct Button {
    rect: Rect,
    label: &'static str,
}

impl Button {
    fn new(rect: Rect, label: &'static str) -> Self {
        Self { rect, label }
    }
}

fn trigger_action(backend: &Backend, busy: &Arc<AtomicBool>, volume: &SharedVolume, idx: usize) {
    if busy.swap(true, Ordering::SeqCst) {
        return;
    }
    let backend = backend.clone();
    let busy = busy.clone();
    let volume = volume.clone();
    thread::spawn(move || {
        let set_volume = |v| {
            if let Ok(mut guard) = volume.lock() {
                *guard = v;
            }
        };
        match idx {
            0 => {
                if let Err(e) = backend.turn_on() {
                    eprintln!("action error: {e}");
                }
            }
            1 => {
                if let Err(e) = backend.turn_off() {
                    eprintln!("action error: {e}");
                }
            }
            2 => set_volume(backend.change_volume(-5)),
            3 => set_volume(backend.change_volume(5)),
            _ => {}
        }
        busy.store(false, Ordering::SeqCst);
    });
}

#[derive(Clone, Copy)]
enum Anchor {
    Center,
    Left,
}

fn draw_text(
    canvas: &mut Canvas<Window>,
    cache: &mut TextCache,
    fonts: &Fonts,
    font: FontId,
    text: &str,
    (x, y): (i32, i32),
    anchor: Anchor,
    color: Color,
) -> Result<(), String> {
    if text.is_empty() {
        return Ok(());
    }
    let texture = cache.get(fonts, font, text, color)?;
    let q = texture.query();
    let rect = match anchor {
        Anchor::Center => Rect::new(x - q.width as i32 / 2, y - q.height as i32 / 2, q.width, q.height),
        Anchor::Left => Rect::new(x, y, q.width, q.height),
    };
    canvas.copy(texture, None, Some(rect))
}

#[allow(clippy::too_many_arguments)]
fn draw(
    canvas: &mut Canvas<Window>,
    cache: &mut TextCache,
    fonts: &Fonts,
    backend: &Backend,
    busy: &Arc<AtomicBool>,
    volume: &SharedVolume,
    buttons: &[Button; 4],
    focus_idx: usize,
) -> Result<(), String> {
    canvas.set_draw_color(Color::RGB(18, 20, 24));
    canvas.clear();

    let active = backend.is_active();
    let is_busy = busy.load(Ordering::SeqCst);
    let status = backend.status();
    let vol = volume.lock().ok().and_then(|v| *v);
    let cx = SCREEN_W as i32 / 2;

    draw_text(canvas, cache, fonts, FontId::Title, "Bluetooth Speaker", (cx, 16), Anchor::Center, Color::RGB(240, 240, 240))?;
    let (mode_text, mode_color) = if active {
        ("Mode: ON", Color::RGB(80, 200, 120))
    } else {
        ("Mode: OFF", Color::RGB(220, 90, 90))
    };
    draw_text(canvas, cache, fonts, FontId::Small, mode_text, (cx, 36), Anchor::Center, mode_color)?;

    for (i, btn) in buttons.iter().enumerate() {
        let focused = i == focus_idx;
        let (base, hover) = match i {
            0 => (Color::RGB(34, 139, 34), Color::RGB(50, 170, 50)),
            1 => (Color::RGB(178, 34, 34), Color::RGB(210, 60, 60)),
            _ => (Color::RGB(55, 70, 95), Color::RGB(75, 95, 125)),
        };
        let color = if is_busy { Color::RGB(90, 90, 90) } else if focused { hover } else { base };
        canvas.set_draw_color(color);
        canvas.fill_rect(btn.rect)?;
        canvas.set_draw_color(if focused { Color::RGB(255, 255, 255) } else { Color::RGB(40, 40, 40) });
        canvas.draw_rect(btn.rect)?;
        if focused {
            let r = btn.rect;
            canvas.draw_rect(Rect::new(r.x - 1, r.y - 1, r.width() + 2, r.height() + 2))?;
        }
        let text_color = if is_busy { Color::RGB(180, 180, 180) } else { Color::RGB(255, 255, 255) };
        let font = if i <= 1 { FontId::Button } else { FontId::Small };
        let c = btn.rect.center();
        draw_text(canvas, cache, fonts, font, btn.label, (c.x, c.y), Anchor::Center, text_color)?;
    }

    let vol_text = match vol {
        Some(v) => format!("Vol: {v}%"),
        None => "Vol: --".to_string(),
    };
    draw_text(canvas, cache, fonts, FontId::Small, &vol_text, (cx, 119), Anchor::Center, Color::RGB(210, 210, 210))?;

    let status_rect = Rect::new(10, 140, SCREEN_W - 20, 24);
    canvas.set_draw_color(Color::RGB(35, 38, 45));
    canvas.fill_rect(status_rect)?;
    canvas.set_draw_color(Color::RGB(70, 70, 80));
    canvas.draw_rect(status_rect)?;

    let trimmed = trim_to_width(&fonts.status, &status, status_rect.width() as i32 - 10);
    draw_text(canvas, cache, fonts, FontId::Status, &trimmed, (14, 144), Anchor::Left, Color::RGB(220, 220, 220))?;

    if is_busy {
        draw_text(canvas, cache, fonts, FontId::Small, "Please wait...", (SCREEN_W as i32 - 95, 36), Anchor::Left, Color::RGB(255, 210, 80))?;
    }

    Ok(())
}

/// Shorten `text` with "..." until it fits in `max_width` pixels.
fn trim_to_width(font: &Font, text: &str, max_width: i32) -> String {
    let fits = |s: &str| font.size_of(s).map(|(w, _)| w as i32 <= max_width).unwrap_or(true);
    if fits(text) {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    for len in (0..chars.len()).rev() {
        let candidate: String = chars[..len].iter().collect::<String>() + "...";
        if fits(&candidate) {
            return candidate;
        }
    }
    "...".to_string()
}

fn find_font() -> Option<String> {
    if let Ok(p) = std::env::var("BT_SPEAKER_FONT") {
        if Path::new(&p).is_file() {
            return Some(p);
        }
    }
    let candidates = [
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
        "/usr/share/fonts/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "C:\\Windows\\Fonts\\arial.ttf",
        "C:\\Windows\\Fonts\\segoeui.ttf",
    ];
    candidates.iter().find(|p| Path::new(p).is_file()).map(|p| p.to_string())
}
