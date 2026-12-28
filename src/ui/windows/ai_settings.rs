//! Native dialog for AI-correction settings (Gemini keys, prompt, proxy).
//! Keys are shown only masked; pasting new keys replaces the stored set.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    BS_AUTOCHECKBOX, BS_PUSHBUTTON, CREATESTRUCTW, CreateWindowExW, DefWindowProcW,
    ES_AUTOHSCROLL, ES_AUTOVSCROLL, ES_MULTILINE, ES_PASSWORD, GWLP_USERDATA, GetWindowLongPtrW,
    GetWindowTextLengthW, GetWindowTextW, HMENU, PostMessageW, RegisterClassExW, SW_HIDE, SW_SHOW,
    SendMessageW, SetForegroundWindow, SetWindowLongPtrW, SetWindowTextW, ShowWindow, WINDOW_STYLE,
    WM_APP, WM_CLOSE, WM_COMMAND, WM_CREATE, WM_CTLCOLORBTN, WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC, WM_ERASEBKGND, WM_NCDESTROY, WM_PAINT, WNDCLASSEXW, WS_CAPTION, WS_CHILD,
    WS_CLIPCHILDREN, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};
use windows::core::{PCWSTR, w};

use super::canvas::{
    CanvasResources, RectF, apply_dwm_window_theme, d2d_color, detect_windows_theme, draw_card,
    draw_text,
};
use super::settings::SettingsAction;
use crate::ui::theme::ThemePalette;
use windows::Win32::Graphics::Direct2D::ID2D1HwndRenderTarget;
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreateSolidBrush,
    DEFAULT_CHARSET, DEFAULT_PITCH, EndPaint, FF_DONTCARE, InvalidateRect, OUT_DEFAULT_PRECIS,
    PAINTSTRUCT, SetBkMode,
    SetTextColor, TRANSPARENT,
};
use crate::ai::{KeyPool, ProxyConfig, correct_text, mask_key, parse_keys};
use crate::ai_transport::UreqTransport;
use crate::secret::{decrypt_secret, encrypt_secret};
use crate::storage::config::UserConfig;

const WM_AI_TEST_RESULT: u32 = WM_APP + 41;
const WM_AI_MODELS_RESULT: u32 = WM_APP + 42;
const BM_GETCHECK: u32 = 0x00F0;
const BM_SETCHECK: u32 = 0x00F1;

const ID_AI_ENABLED: usize = 101;
const ID_KEYS: usize = 102;
const ID_MODEL: usize = 103;
const ID_PROMPT: usize = 104;
const ID_PROXY_ENABLED: usize = 105;
const ID_PROXY_URL: usize = 106;
const ID_PROXY_USER: usize = 107;
const ID_PROXY_PASS: usize = 108;
const ID_SAVE: usize = 109;
const ID_CANCEL: usize = 110;
const ID_TEST: usize = 111;
const ID_RESET_PROMPT: usize = 112;
const ID_CLEAR_KEYS: usize = 113;
const ID_STATUS: usize = 114;
const ID_KEYS_STATUS: usize = 115;
const ID_REFRESH_MODELS: usize = 116;

struct State {
    hwnd: HWND,
    config: UserConfig,
    action_tx: Sender<SettingsAction>,
    clear_keys: bool,
    res: Option<CanvasResources>,
    rt: Option<ID2D1HwndRenderTarget>,
    palette: ThemePalette,
    brush_card: isize,
}

pub struct AiSettingsWindow {
    hwnd: HWND,
    state: Rc<RefCell<State>>,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn child(
    parent: HWND,
    class: PCWSTR,
    text: &str,
    style: WINDOW_STYLE,
    x: i32,
    y: i32,
    wdt: i32,
    hgt: i32,
    id: usize,
) -> HWND {
    let text_w = wide(text);
    unsafe {
        CreateWindowExW(
            Default::default(),
            class,
            PCWSTR(text_w.as_ptr()),
            style | WS_CHILD | WS_VISIBLE,
            x,
            y,
            wdt,
            hgt,
            Some(parent),
            Some(HMENU(id as *mut _)),
            None,
            None,
        )
        .unwrap_or_default()
    }
}

unsafe fn get_text(hwnd: HWND, id: usize) -> String {
    unsafe {
        let ctl = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(Some(hwnd), id as i32)
            .unwrap_or_default();
        let len = GetWindowTextLengthW(ctl);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let n = GetWindowTextW(ctl, &mut buf);
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }
}

unsafe fn set_text(hwnd: HWND, id: usize, text: &str) {
    unsafe {
        if let Ok(ctl) =
            windows::Win32::UI::WindowsAndMessaging::GetDlgItem(Some(hwnd), id as i32)
        {
            let w = wide(text);
            let _ = SetWindowTextW(ctl, PCWSTR(w.as_ptr()));
        }
    }
}

unsafe fn is_checked(hwnd: HWND, id: usize) -> bool {
    unsafe {
        if let Ok(ctl) =
            windows::Win32::UI::WindowsAndMessaging::GetDlgItem(Some(hwnd), id as i32)
        {
            SendMessageW(ctl, BM_GETCHECK, None, None).0 == 1
        } else {
            false
        }
    }
}

unsafe fn set_checked(hwnd: HWND, id: usize, on: bool) {
    unsafe {
        if let Ok(ctl) =
            windows::Win32::UI::WindowsAndMessaging::GetDlgItem(Some(hwnd), id as i32)
        {
            SendMessageW(ctl, BM_SETCHECK, Some(WPARAM(on as usize)), None);
        }
    }
}

impl AiSettingsWindow {
    pub fn create(action_tx: Sender<SettingsAction>) -> Result<Self, String> {
        unsafe {
            let instance = GetModuleHandleW(None).map_err(|e| e.to_string())?.into();
            let class = w!("AvanevisAiSettings");
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                lpszClassName: class,
                ..Default::default()
            };
            RegisterClassExW(&wc);
            let palette = ThemePalette::for_mode(detect_windows_theme());
            let brush_card = CreateSolidBrush(windows::Win32::Foundation::COLORREF(
                (palette.card_bg.r * 255.0) as u32
                    | (((palette.card_bg.g * 255.0) as u32) << 8)
                    | (((palette.card_bg.b * 255.0) as u32) << 16),
            ))
            .0 as isize;
            let state = Rc::new(RefCell::new(State {
                hwnd: HWND::default(),
                config: UserConfig::default(),
                action_tx,
                clear_keys: false,
                res: CanvasResources::new().ok(),
                rt: None,
                palette,
                brush_card,
            }));
            let raw = Rc::into_raw(state.clone());
            let title = wide("آوانویس — اصلاح AI");
            let hwnd = CreateWindowExW(
                Default::default(),
                class,
                PCWSTR(title.as_ptr()),
                WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN,
                200,
                120,
                580,
                760,
                None,
                None,
                Some(instance),
                Some(raw as *const _),
            )
            .map_err(|e| {
                let _ = Rc::from_raw(raw);
                e.to_string()
            })?;
            state.borrow_mut().hwnd = hwnd;
            apply_dwm_window_theme(hwnd, &state.borrow().palette);
            Ok(Self { hwnd, state })
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn show(&self, config: &UserConfig) {
        {
            let mut st = self.state.borrow_mut();
            st.config = config.clone();
            st.clear_keys = false;
        }
        unsafe {
            set_checked(self.hwnd, ID_AI_ENABLED, config.ai_correction_enabled);
            set_text(self.hwnd, ID_KEYS, "");
            let masked: Vec<String> = config
                .ai_keys_encrypted
                .iter()
                .map(|k| mask_key(&decrypt_secret(k)))
                .collect();
            set_text(
                self.hwnd,
                ID_KEYS_STATUS,
                &if masked.is_empty() {
                    "کلیدی ذخیره نشده است.".to_string()
                } else {
                    format!("کلیدهای ذخیره‌شده ({}): {}", masked.len(), masked.join(" ، "))
                },
            );
            populate_models(self.hwnd, &crate::ai::DEFAULT_MODELS.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &config.ai_model);
            set_text(self.hwnd, ID_PROMPT, &config.ai_system_prompt.replace('\n', "\r\n"));
            set_checked(self.hwnd, ID_PROXY_ENABLED, config.ai_proxy_enabled);
            set_text(self.hwnd, ID_PROXY_URL, &config.ai_proxy_url);
            set_text(self.hwnd, ID_PROXY_USER, &config.ai_proxy_username);
            set_text(self.hwnd, ID_PROXY_PASS, "");
            set_text(self.hwnd, ID_STATUS, "");
            let _ = InvalidateRect(Some(self.hwnd), None, false);
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
        }
    }
}

unsafe fn populate_models(hwnd: HWND, models: &[String], selected: &str) {
    unsafe {
        if let Ok(ctl) = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(Some(hwnd), ID_MODEL as i32) {
            SendMessageW(ctl, 0x014B, Some(WPARAM(0)), Some(LPARAM(0))); // CB_RESETCONTENT
            for m in models {
                let w = wide(m);
                SendMessageW(ctl, 0x0143, Some(WPARAM(0)), Some(LPARAM(w.as_ptr() as isize))); // CB_ADDSTRING
            }
        }
        set_text(hwnd, ID_MODEL, selected);
    }
}

fn run_refresh_models(st: &State) {
    crate::storage::logger::log_event(crate::storage::logger::LogLevel::Info, "ai-models", "refresh clicked");
    let cfg = match collect_config(st) { Ok(c) => c, Err(e) => { unsafe { set_text(st.hwnd, ID_STATUS, &e) }; return; } };
    let keys: Vec<String> = cfg.ai_keys_encrypted.iter().map(|k| decrypt_secret(k)).filter(|k| !k.is_empty()).collect();
    if keys.is_empty() {
        unsafe {
            populate_models(st.hwnd, &crate::ai::DEFAULT_MODELS.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &cfg.ai_model);
            set_text(st.hwnd, ID_STATUS, "کلیدی نیست؛ لیست پیش‌فرض مدل‌ها نشان داده شد.");
        }
        return;
    }
    let proxy = if cfg.ai_proxy_enabled {
        match ProxyConfig::parse(&cfg.ai_proxy_url, &cfg.ai_proxy_username, &decrypt_secret(&cfg.ai_proxy_password_encrypted)) {
            Ok(p) => Some(p),
            Err(e) => { unsafe { set_text(st.hwnd, ID_STATUS, &e) }; return; }
        }
    } else { None };
    unsafe { set_text(st.hwnd, ID_STATUS, "در حال گرفتن لیست مدل‌ها از Gemini…") };
    let hwnd_raw = st.hwnd.0 as isize;
    let selected = cfg.ai_model.clone();
    std::thread::spawn(move || {
        let result = crate::ai_transport::fetch_models(&keys[0], proxy.as_ref(), Duration::from_secs(15));
        let boxed = Box::into_raw(Box::new((result, selected)));
        unsafe { let _ = PostMessageW(Some(HWND(hwnd_raw as *mut _)), WM_AI_MODELS_RESULT, WPARAM(0), LPARAM(boxed as isize)); }
    });
}

fn collect_config(st: &State) -> Result<UserConfig, String> {
    let hwnd = st.hwnd;
    let mut cfg = st.config.clone();
    unsafe {
        cfg.ai_correction_enabled = is_checked(hwnd, ID_AI_ENABLED);
        let new_keys = parse_keys(&get_text(hwnd, ID_KEYS));
        if st.clear_keys {
            cfg.ai_keys_encrypted.clear();
        }
        if !new_keys.is_empty() {
            cfg.ai_keys_encrypted = new_keys.iter().map(|k| encrypt_secret(k)).collect();
        }
        cfg.ai_model = get_text(hwnd, ID_MODEL).trim().to_string();
        cfg.ai_system_prompt = get_text(hwnd, ID_PROMPT).replace("\r\n", "\n");
        cfg.ai_proxy_enabled = is_checked(hwnd, ID_PROXY_ENABLED);
        cfg.ai_proxy_url = get_text(hwnd, ID_PROXY_URL).trim().to_string();
        cfg.ai_proxy_username = get_text(hwnd, ID_PROXY_USER).trim().to_string();
        let pass = get_text(hwnd, ID_PROXY_PASS);
        if !pass.is_empty() {
            cfg.ai_proxy_password_encrypted = encrypt_secret(&pass);
        }
    }
    if cfg.ai_proxy_enabled {
        ProxyConfig::parse(
            &cfg.ai_proxy_url,
            &cfg.ai_proxy_username,
            &decrypt_secret(&cfg.ai_proxy_password_encrypted),
        )?;
    }
    Ok(cfg.sanitized())
}

fn run_test(st: &State) {
    crate::storage::logger::log_event(crate::storage::logger::LogLevel::Info, "ai-test", "test button clicked");
    let cfg = match collect_config(st) {
        Ok(c) => c,
        Err(e) => {
            unsafe { set_text(st.hwnd, ID_STATUS, &e) };
            return;
        }
    };
    let keys: Vec<String> = cfg
        .ai_keys_encrypted
        .iter()
        .map(|k| decrypt_secret(k))
        .filter(|k| !k.is_empty())
        .collect();
    if keys.is_empty() {
        unsafe { set_text(st.hwnd, ID_STATUS, "اول کلید Gemini را وارد و ذخیره کنید.") };
        return;
    }
    let proxy = if cfg.ai_proxy_enabled {
        match ProxyConfig::parse(
            &cfg.ai_proxy_url,
            &cfg.ai_proxy_username,
            &decrypt_secret(&cfg.ai_proxy_password_encrypted),
        ) {
            Ok(p) => Some(p),
            Err(e) => {
                unsafe { set_text(st.hwnd, ID_STATUS, &e) };
                return;
            }
        }
    } else {
        None
    };
    unsafe { set_text(st.hwnd, ID_STATUS, "در حال تست اتصال…") };
    let hwnd_raw = st.hwnd.0 as isize;
    std::thread::spawn(move || {
        let mut pool = KeyPool::new(keys);
        let cancel = AtomicBool::new(false);
        let result = correct_text(
            &UreqTransport,
            &mut pool,
            &cfg.ai_model,
            &cfg.ai_system_prompt,
            "سلام سلام دنیا",
            proxy.as_ref(),
            &cancel,
            Instant::now() + Duration::from_secs(20),
        );
        let msg = match result {
            Ok(text) => format!("اتصال سالم است. نمونه‌ی اصلاح: {text}"),
            Err(e) => format!("تست ناموفق: {}", e.user_message()),
        };
        let boxed = Box::into_raw(Box::new(msg));
        unsafe {
            let _ = PostMessageW(
                Some(HWND(hwnd_raw as *mut _)),
                WM_AI_TEST_RESULT,
                WPARAM(0),
                LPARAM(boxed as isize),
            );
        }
    });
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        if msg == WM_CREATE {
            let cs = &*(lparam.0 as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            build_controls(hwnd);
            return LRESULT(0);
        }
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<State>;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let state = &*ptr;
        match msg {
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                if let Ok(mut st) = state.try_borrow_mut() {
                    paint_ai(&mut st);
                }
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
                let hdc = windows::Win32::Graphics::Gdi::HDC(wparam.0 as *mut _);
                let _ = SetBkMode(hdc, TRANSPARENT);
                if let Ok(st) = state.try_borrow() {
                    let c = st.palette.text_primary;
                    let _ = SetTextColor(
                        hdc,
                        windows::Win32::Foundation::COLORREF(
                            (c.r * 255.0) as u32
                                | (((c.g * 255.0) as u32) << 8)
                                | (((c.b * 255.0) as u32) << 16),
                        ),
                    );
                    return LRESULT(st.brush_card);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_CLOSE => {
                let _ = ShowWindow(hwnd, SW_HIDE);
                LRESULT(0)
            }
            WM_AI_TEST_RESULT => {
                let boxed = Box::from_raw(lparam.0 as *mut String);
                crate::storage::logger::log_event(crate::storage::logger::LogLevel::Info, "ai-test", "test finished");
                set_text(hwnd, ID_STATUS, &boxed);
                LRESULT(0)
            }
            WM_AI_MODELS_RESULT => {
                let boxed = Box::from_raw(lparam.0 as *mut (Result<Vec<String>, crate::ai::AiError>, String));
                let (result, selected) = *boxed;
                match result {
                    Ok(models) if !models.is_empty() => {
                        let n = models.len();
                        populate_models(hwnd, &models, &selected);
                        set_text(hwnd, ID_STATUS, &format!("{n} مدل از Gemini گرفته شد؛ از لیست انتخاب کنید."));
                    }
                    _ => {
                        populate_models(hwnd, &crate::ai::DEFAULT_MODELS.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &selected);
                        set_text(hwnd, ID_STATUS, "گرفتن لیست مدل‌ها نشد؛ لیست پیش‌فرض نشان داده شد.");
                    }
                }
                LRESULT(0)
            }
            WM_COMMAND => {
                let id = wparam.0 & 0xFFFF;
                match id {
                    ID_SAVE => {
                        let st = state.borrow();
                        match collect_config(&st) {
                            Ok(cfg) => {
                                let _ = st.action_tx.send(SettingsAction::ConfigUpdated(cfg));
                                set_text(hwnd, ID_STATUS, "ذخیره شد.");
                                let _ = ShowWindow(hwnd, SW_HIDE);
                            }
                            Err(e) => set_text(hwnd, ID_STATUS, &e),
                        }
                    }
                    ID_CANCEL => {
                        let _ = ShowWindow(hwnd, SW_HIDE);
                    }
                    ID_TEST => run_test(&state.borrow()),
                    ID_REFRESH_MODELS => run_refresh_models(&state.borrow()),
                    ID_RESET_PROMPT => {
                        set_text(
                            hwnd,
                            ID_PROMPT,
                            &crate::ai::DEFAULT_SYSTEM_PROMPT.replace('\n', "\r\n"),
                        );
                    }
                    ID_CLEAR_KEYS => {
                        state.borrow_mut().clear_keys = true;
                        set_text(hwnd, ID_KEYS_STATUS, "کلیدها با ذخیره حذف می‌شوند.");
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            WM_NCDESTROY => {
                let _ = Rc::from_raw(ptr);
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

fn paint_ai(st: &mut State) {
    if st.rt.is_none() {
        if let Some(res) = st.res.as_ref() {
            st.rt = res.create_hwnd_target(st.hwnd, 96.0).ok();
        }
    }
    let (Some(rt), Some(res)) = (st.rt.as_ref(), st.res.as_ref()) else {
        return;
    };
    let p = st.palette;
    unsafe {
        rt.BeginDraw();
        rt.Clear(Some(&d2d_color(p.window_bg)));
        draw_text(rt, "هوش مصنوعی", &res.fmt_title, RectF::xywh(16.0, 10.0, 300.0, 30.0), p.text_primary);
        draw_card(rt, RectF::xywh(16.0, 48.0, 532.0, 400.0), 12.0, &p);
        draw_card(rt, RectF::xywh(16.0, 460.0, 532.0, 150.0), 12.0, &p);
        draw_text(rt, "اصلاح AI", &res.fmt_section, RectF::xywh(32.0, 56.0, 200.0, 18.0), p.text_secondary);
        draw_text(rt, "کلیدهای Gemini — هر کلید در یک خط (خالی = کلیدهای قبلی می‌مانند)", &res.fmt_caption, RectF::xywh(32.0, 106.0, 500.0, 18.0), p.text_secondary);
        draw_text(rt, "مدل (از لیست انتخاب کنید یا دستی بنویسید)", &res.fmt_caption, RectF::xywh(32.0, 204.0, 400.0, 18.0), p.text_secondary);
        draw_text(rt, "سیستم‌پرامپت اصلاح", &res.fmt_caption, RectF::xywh(32.0, 260.0, 300.0, 18.0), p.text_secondary);
        draw_text(rt, "پروکسی", &res.fmt_section, RectF::xywh(32.0, 468.0, 200.0, 18.0), p.text_secondary);
        draw_text(rt, "آدرس پروکسی (مثل socks5://127.0.0.1:1080)", &res.fmt_caption, RectF::xywh(32.0, 518.0, 400.0, 18.0), p.text_secondary);
        draw_text(rt, "نام کاربری", &res.fmt_caption, RectF::xywh(32.0, 566.0, 200.0, 18.0), p.text_secondary);
        draw_text(rt, "رمز (خالی = بدون تغییر)", &res.fmt_caption, RectF::xywh(290.0, 566.0, 200.0, 18.0), p.text_secondary);
        let _ = rt.EndDraw(None, None);
    }
}

unsafe fn build_controls(hwnd: HWND) {
    unsafe {
        let edit = (ES_MULTILINE | ES_AUTOVSCROLL) as u32;
        child(hwnd, w!("BUTTON"), "اصلاح AI (Gemini) روشن باشد",
            WINDOW_STYLE(BS_AUTOCHECKBOX as u32) | WS_TABSTOP, 200, 54, 332, 24, ID_AI_ENABLED);
        child(hwnd, w!("EDIT"), "", WINDOW_STYLE(edit) | WS_TABSTOP | WS_VSCROLL,
            32, 126, 500, 52, ID_KEYS);
        child(hwnd, w!("STATIC"), "", WINDOW_STYLE(0), 32, 182, 400, 20, ID_KEYS_STATUS);
        child(hwnd, w!("BUTTON"), "حذف کلیدها",
            WINDOW_STYLE(BS_PUSHBUTTON as u32) | WS_TABSTOP, 444, 180, 88, 24, ID_CLEAR_KEYS);
        child(hwnd, w!("COMBOBOX"), "", WINDOW_STYLE(0x0002 | 0x0040) | WS_TABSTOP | WS_VSCROLL,
            32, 224, 300, 220, ID_MODEL);
        child(hwnd, w!("BUTTON"), "تازه‌سازی لیست مدل‌ها",
            WINDOW_STYLE(BS_PUSHBUTTON as u32) | WS_TABSTOP, 344, 224, 188, 26, ID_REFRESH_MODELS);
        child(hwnd, w!("EDIT"), "", WINDOW_STYLE(edit) | WS_TABSTOP | WS_VSCROLL,
            32, 280, 500, 108, ID_PROMPT);
        child(hwnd, w!("BUTTON"), "برگرداندن پرامپت پیش‌فرض",
            WINDOW_STYLE(BS_PUSHBUTTON as u32) | WS_TABSTOP, 332, 396, 200, 26, ID_RESET_PROMPT);
        child(hwnd, w!("BUTTON"), "پروکسی برای API روشن باشد",
            WINDOW_STYLE(BS_AUTOCHECKBOX as u32) | WS_TABSTOP, 232, 466, 300, 24, ID_PROXY_ENABLED);
        child(hwnd, w!("EDIT"), "", WINDOW_STYLE(ES_AUTOHSCROLL as u32) | WS_TABSTOP,
            32, 538, 500, 24, ID_PROXY_URL);
        child(hwnd, w!("EDIT"), "", WINDOW_STYLE(ES_AUTOHSCROLL as u32) | WS_TABSTOP,
            32, 584, 242, 24, ID_PROXY_USER);
        child(hwnd, w!("EDIT"), "", WINDOW_STYLE((ES_AUTOHSCROLL | ES_PASSWORD) as u32) | WS_TABSTOP,
            290, 584, 242, 24, ID_PROXY_PASS);
        child(hwnd, w!("BUTTON"), "تست اتصال",
            WINDOW_STYLE(BS_PUSHBUTTON as u32) | WS_TABSTOP, 16, 622, 140, 32, ID_TEST);
        child(hwnd, w!("BUTTON"), "ذخیره",
            WINDOW_STYLE(BS_PUSHBUTTON as u32) | WS_TABSTOP, 344, 622, 95, 32, ID_SAVE);
        child(hwnd, w!("BUTTON"), "لغو",
            WINDOW_STYLE(BS_PUSHBUTTON as u32) | WS_TABSTOP, 449, 622, 95, 32, ID_CANCEL);
        child(hwnd, w!("STATIC"), "", WINDOW_STYLE(0), 16, 662, 532, 44, ID_STATUS);
        // Same UI font as the rest of the app on every control.
        let font_name = wide("Segoe UI");
        let font = CreateFontW(-15, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
            PCWSTR(font_name.as_ptr()));
        for id in [ID_AI_ENABLED, ID_KEYS, ID_MODEL, ID_PROMPT, ID_PROXY_ENABLED,
                   ID_PROXY_URL, ID_PROXY_USER, ID_PROXY_PASS, ID_SAVE, ID_CANCEL,
                   ID_TEST, ID_RESET_PROMPT, ID_CLEAR_KEYS, ID_STATUS, ID_KEYS_STATUS,
                   ID_REFRESH_MODELS] {
            if let Ok(ctl) = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(Some(hwnd), id as i32) {
                SendMessageW(ctl, 0x0030, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
            }
        }
    }
}
