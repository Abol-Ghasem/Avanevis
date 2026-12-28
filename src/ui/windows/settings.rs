use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::Mutex;

use crossbeam_channel::{Sender, unbounded};
use windows::Win32::Foundation::{D2DERR_RECREATE_TARGET, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U;
use windows::Win32::Graphics::Direct2D::ID2D1HwndRenderTarget;
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, ClientToScreen, CreateFontW,
    CreateSolidBrush, DEFAULT_CHARSET, DEFAULT_PITCH, EndPaint, FF_DONTCARE, FW_NORMAL,
    GetDC, HBRUSH, InvalidateRect, OUT_DEFAULT_PRECIS, PAINTSTRUCT, ReleaseDC, SetBkColor,
    SetTextColor,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB};
use windows::Win32::UI::Shell::DragAcceptFiles;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CREATESTRUCTW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DestroyWindow, GWLP_USERDATA, GetWindowLongPtrW, KillTimer, MF_CHECKED, MF_STRING,
    MF_UNCHECKED, RegisterClassExW, SW_HIDE, SWP_NOMOVE, SWP_NOZORDER,
    PostMessageW, SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, SetWindowTextW,
    ShowWindow, SW_RESTORE,
    TPM_LEFTALIGN, TPM_RETURNCMD, TPM_TOPALIGN, TrackPopupMenu, WA_INACTIVE, WM_ACTIVATE, WM_APP,
    ES_AUTOHSCROLL, ES_AUTOVSCROLL, ES_MULTILINE, ES_PASSWORD, GetDlgItem, GetWindowTextLengthW,
    GetWindowTextW, HMENU, SendMessageW, WM_CLOSE, WM_COMMAND, WM_CREATE, WM_CTLCOLOREDIT,
    WM_DPICHANGED, WM_DROPFILES, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_NCDESTROY, WM_PAINT, WM_SETTINGCHANGE, WM_SIZE, WM_TIMER, WNDCLASSEXW,
    WINDOW_STYLE, WS_CAPTION, WS_CHILD, WS_EX_CONTROLPARENT, WS_MINIMIZEBOX, WS_OVERLAPPED,
    WS_CLIPCHILDREN, WS_MAXIMIZEBOX, WS_SYSMENU, WS_TABSTOP, WS_THICKFRAME, WS_VISIBLE, WS_VSCROLL,
};
use windows::core::PCWSTR;

use super::canvas::{
    ButtonStyle, CanvasResources, IconKind, RectF, apply_dwm_window_theme, brush, d2d_color,
    detect_windows_theme, draw_button, draw_card, draw_focus_ring, draw_icon, draw_keycaps,
    draw_progress_bar, draw_segmented, draw_selector, draw_switch, draw_text, draw_vu_meter,
    request_mouse_leave, scaled_window_size, segmented_rects, wide_null,
};
use crate::audio::capture::{AudioInputDeviceInfo, list_input_devices};
use crate::hotkey::binding::{HotkeyBinding, ModifierKey, TriggerMode, VK_ESCAPE, is_modifier_vk};
use crate::hotkey::win32_hook::Win32KeyboardHook;
use crate::storage::config::{LanguageMode, UserConfig};
use crate::ui::theme::{
    CONTROL_RADIUS, SettingsLayoutMetrics, ThemePalette, hotkey_keycaps, language_segment_label,
    smooth_level, trigger_mode_segment_label,
};
use crate::update::UpdateStatus;

const SETTINGS_CLASS: &str = "TinyASRDesktopSettingsWnd";
const TIMER_ANIM_ID: usize = 77;
const WM_APP_MIC_MENU: u32 = WM_APP + 6;
const WM_APP_SET_PAGE: u32 = WM_APP + 7;
const WM_APP_AI_RESULT: u32 = WM_APP + 8;
const WM_APP_AI_MODELS: u32 = WM_APP + 9;
// Native child control ids on the AI page.
const ID_AI_KEYS: usize = 201;
const ID_AI_MODEL: usize = 202;
const ID_AI_PROMPT: usize = 203;
const ID_AI_PROXY_URL: usize = 204;
const ID_AI_PROXY_USER: usize = 205;
const ID_AI_PROXY_PASS: usize = 206;
const ID_AI_BASE_URL: usize = 207;

pub static HOTKEY_CAPTURE_RX: Mutex<Option<crossbeam_channel::Receiver<(u32, bool)>>> =
    Mutex::new(None);

#[derive(Clone, Debug)]
pub enum SettingsAction {
    ConfigUpdated(UserConfig),
    ToggleMicTest(bool),
    MinimizedToTray,
    ExitRequested,
    OpenImport,
    OpenAiSettings,
    DroppedAudio(Result<std::path::PathBuf, String>),
    CheckUpdates,
    InstallUpdate,
    OpenReleaseNotes,
    /// In-app DICTATE NOW hold button: true = mouse-down (start), false = up (stop).
    DictateHold(bool),
    /// Copy the dictated text (coordinator uses copy_text_to_clipboard).
    DictateCopy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Home,
    Settings,
    Ai,
}

impl Page {
    const fn title(self) -> &'static str {
        match self {
            Page::Home => "Home",
            Page::Settings => "تنظیمات",
            Page::Ai => "هوش مصنوعی",
        }
    }

    const fn height(self) -> f32 {
        match self {
            Page::Home => 356.0,
            Page::Settings => 412.0,
            Page::Ai => 740.0,
        }
    }
}

const RAIL_W: f32 = 72.0;
const CONTENT_W: f32 = 460.0;
const WIN_W: f32 = RAIL_W + CONTENT_W;
const RAIL_ITEM_H: f32 = 64.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ControlId {
    NavHome,
    NavSettings,
    NavAi,
    AiSwitch,
    AiClearKeysBtn,
    AiRefreshModelsBtn,
    AiResetPromptBtn,
    AiProxySwitch,
    AiTestBtn,
    AiSaveBtn,
    AiCopyLogBtn,
    AiOpenLogBtn,
    DictateBtn,
    DictateCopyBtn,
    DictateClearBtn,
    HotkeyBtn,
    ModeSeg(usize),
    LangSeg(usize),
    MicSelector,
    MicTestBtn,
    SwitchLive,
    SwitchSound,
    SwitchAutostart,
    SwitchAutoUpdates,
    UpdateBtn,
    ReleaseNotesBtn,
    ImportBtn,
    ExitBtn,
    MinimizeBtn,
}

#[derive(Clone, Copy, Debug)]
struct SettingsLayout {
    rail_home: RectF,
    rail_settings: RectF,
    rail_ai: RectF,
    page_title: RectF,
    card_dictate: RectF,
    btn_dictate: RectF,
    dictate_box: RectF,
    dictate_status: RectF,
    btn_dictate_copy: RectF,
    btn_dictate_clear: RectF,
    card_dictation: RectF,
    keycaps_max_right: f32,
    keycaps_start_x: f32,
    keycaps_cy: f32,
    btn_hotkey: RectF,
    seg_mode: RectF,
    seg_lang: RectF,
    card_mic: RectF,
    mic_selector: RectF,
    vu_meter: RectF,
    btn_mic_test: RectF,
    card_system: RectF,
    switch_rows: [RectF; 4],
    switches: [RectF; 4],
    divider_y: f32,
    update_status: RectF,
    update_progress: RectF,
    paths_line: RectF,
    btn_update: RectF,
    btn_release_notes: RectF,
    btn_import: RectF,
    card_ai: RectF,
    ai_switch_row: RectF,
    ai_switch: RectF,
    ai_keys_edit: RectF,
    ai_base_url_edit: RectF,
    ai_keys_status: RectF,
    ai_btn_clear_keys: RectF,
    ai_model_combo: RectF,
    ai_btn_refresh_models: RectF,
    ai_prompt_edit: RectF,
    ai_btn_reset_prompt: RectF,
    card_proxy: RectF,
    ai_proxy_switch_row: RectF,
    ai_proxy_switch: RectF,
    ai_proxy_url_edit: RectF,
    ai_proxy_user_edit: RectF,
    ai_proxy_pass_edit: RectF,
    ai_btn_test: RectF,
    ai_btn_save: RectF,
    ai_btn_copy_log: RectF,
    ai_btn_open_log: RectF,
    ai_status: RectF,
    btn_exit: RectF,
    btn_minimize: RectF,
}

/// Extra vertical space consumed by the Dictate now card (task §1).
const DICTATE_SHIFT: f32 = 128.0;

fn compute_settings_layout(_page: Page) -> SettingsLayout { compute_settings_layout_w(_page, WIN_W) }
fn compute_settings_layout_w(_page: Page, win_w: f32) -> SettingsLayout {
    let pad = SettingsLayoutMetrics::PAD_X;
    let ox = RAIL_W;
    let cw = (win_w - RAIL_W - pad * 2.0).max(428.0);
    let inner_x = ox + pad + 12.0;
    let inner_w = cw - 24.0; // 404.0
    let sh = DICTATE_SHIFT;

    SettingsLayout {
        rail_home: RectF::xywh(0.0, 16.0, RAIL_W, RAIL_ITEM_H),
        rail_settings: RectF::xywh(0.0, 16.0 + RAIL_ITEM_H + 8.0, RAIL_W, RAIL_ITEM_H),
        rail_ai: RectF::xywh(0.0, 16.0 + (RAIL_ITEM_H + 8.0) * 2.0, RAIL_W, RAIL_ITEM_H),
        page_title: RectF::xywh(ox + pad, 16.0, cw, 28.0),

        // Home: Dictate now card (top) and Dictation card.
        card_dictate: RectF::xywh(ox + pad, 56.0, cw, 120.0),
        btn_dictate: RectF::xywh(inner_x, 84.0, 150.0, 34.0),
        btn_dictate_copy: RectF::xywh(inner_x + inner_w - 168.0, 84.0, 80.0, 34.0),
        btn_dictate_clear: RectF::xywh(inner_x + inner_w - 80.0, 84.0, 80.0, 34.0),
        dictate_box: RectF::xywh(inner_x, 124.0, inner_w, 34.0),
        dictate_status: RectF::xywh(inner_x, 160.0, inner_w, 16.0),

        card_dictation: RectF::xywh(ox + pad, 58.0 + sh, cw, 148.0),
        keycaps_start_x: inner_x + 74.0,
        keycaps_cy: 102.0 + sh,
        keycaps_max_right: inner_x + inner_w - 104.0,
        btn_hotkey: RectF::xywh(inner_x + inner_w - 98.0, 88.0 + sh, 98.0, 28.0),
        seg_mode: RectF::xywh(inner_x + 74.0, 124.0 + sh, inner_w - 74.0, 30.0),
        seg_lang: RectF::xywh(inner_x + 74.0, 162.0 + sh, inner_w - 74.0, 30.0),

        // Settings: Microphone, System and updates, command bar.
        card_mic: RectF::xywh(ox + pad, 56.0, cw, 98.0),
        mic_selector: RectF::xywh(inner_x, 84.0, inner_w, 30.0),
        vu_meter: RectF::xywh(inner_x + 62.0, 127.0, inner_w - 166.0, 10.0),
        btn_mic_test: RectF::xywh(inner_x + inner_w - 96.0, 120.0, 96.0, 26.0),

        card_system: RectF::xywh(ox + pad, 164.0, cw, 184.0),
        switch_rows: [
            RectF::xywh(inner_x, 194.0, inner_w, 25.0),
            RectF::xywh(inner_x, 219.0, inner_w, 25.0),
            RectF::xywh(inner_x, 244.0, inner_w, 25.0),
            RectF::xywh(inner_x, 269.0, inner_w, 25.0),
        ],
        switches: [
            RectF::xywh(inner_x + inner_w - 38.0, 196.5, 38.0, 20.0),
            RectF::xywh(inner_x + inner_w - 38.0, 221.5, 38.0, 20.0),
            RectF::xywh(inner_x + inner_w - 38.0, 246.5, 38.0, 20.0),
            RectF::xywh(inner_x + inner_w - 38.0, 271.5, 38.0, 20.0),
        ],
        divider_y: 298.0,
        update_status: RectF::xywh(inner_x, 303.0, 224.0, 20.0),
        update_progress: RectF::xywh(inner_x, 321.0, 224.0, 3.5),
        paths_line: RectF::xywh(inner_x, 327.0, inner_w, 16.0),
        btn_update: RectF::xywh(inner_x + inner_w - 172.0, 302.0, 172.0, 22.0),
        btn_release_notes: RectF::xywh(-100.0, -100.0, 1.0, 1.0),

        btn_import: RectF::xywh(ox + pad, 360.0, 168.0, 32.0),
        card_ai: RectF::xywh(ox + pad, 56.0, cw, 414.0),
        ai_switch_row: RectF::xywh(inner_x, 66.0, inner_w, 25.0),
        ai_switch: RectF::xywh(inner_x + inner_w - 38.0, 68.5, 38.0, 20.0),
        ai_keys_edit: RectF::xywh(inner_x, 146.0, inner_w, 24.0),
        ai_base_url_edit: RectF::xywh(inner_x, 118.0, inner_w, 24.0),
        ai_keys_status: RectF::xywh(inner_x, 176.0, inner_w - 110.0, 20.0),
        ai_btn_clear_keys: RectF::xywh(inner_x + inner_w - 100.0, 174.0, 100.0, 24.0),
        ai_model_combo: RectF::xywh(inner_x, 226.0, 280.0, 28.0),
        ai_btn_refresh_models: RectF::xywh(inner_x + 292.0, 226.0, 112.0, 28.0),
        ai_prompt_edit: RectF::xywh(inner_x, 284.0, inner_w, 150.0),
        ai_btn_reset_prompt: RectF::xywh(inner_x, 442.0, 200.0, 24.0),
        card_proxy: RectF::xywh(ox + pad, 482.0, cw, 150.0),
        ai_proxy_switch_row: RectF::xywh(inner_x, 492.0, inner_w, 25.0),
        ai_proxy_switch: RectF::xywh(inner_x + inner_w - 38.0, 494.5, 38.0, 20.0),
        ai_proxy_url_edit: RectF::xywh(inner_x, 542.0, inner_w, 24.0),
        ai_proxy_user_edit: RectF::xywh(inner_x, 596.0, 196.0, 24.0),
        ai_proxy_pass_edit: RectF::xywh(inner_x + 208.0, 596.0, 196.0, 24.0),
        ai_btn_test: RectF::xywh(inner_x, 644.0, 110.0, 34.0),
        ai_btn_copy_log: RectF::xywh(inner_x + 118.0, 644.0, 92.0, 34.0),
        ai_btn_open_log: RectF::xywh(inner_x + 218.0, 644.0, 104.0, 34.0),
        ai_btn_save: RectF::xywh(inner_x + inner_w - 110.0, 644.0, 110.0, 34.0),
        ai_status: RectF::xywh(inner_x, 686.0, inner_w, 40.0),
        btn_exit: RectF::xywh(ox + CONTENT_W - pad - 208.0, 360.0, 92.0, 32.0),
        btn_minimize: RectF::xywh(ox + CONTENT_W - pad - 108.0, 360.0, 108.0, 32.0),
    }
}

fn hit_test_layout(layout: &SettingsLayout, page: Page, x: f32, y: f32) -> Option<ControlId> {
    if layout.rail_home.contains(x, y) {
        return Some(ControlId::NavHome);
    }
    if layout.rail_settings.contains(x, y) {
        return Some(ControlId::NavSettings);
    }
    if layout.rail_ai.contains(x, y) {
        return Some(ControlId::NavAi);
    }
    match page {
        Page::Home => {
            if layout.btn_dictate.contains(x, y) {
                return Some(ControlId::DictateBtn);
            }
            if layout.btn_dictate_copy.contains(x, y) {
                return Some(ControlId::DictateCopyBtn);
            }
            if layout.btn_dictate_clear.contains(x, y) {
                return Some(ControlId::DictateClearBtn);
            }
            if layout.btn_hotkey.contains(x, y) {
                return Some(ControlId::HotkeyBtn);
            }
            for (idx, seg) in segmented_rects(layout.seg_mode, 3).into_iter().enumerate() {
                if seg.contains(x, y) {
                    return Some(ControlId::ModeSeg(idx));
                }
            }
            for (idx, seg) in segmented_rects(layout.seg_lang, 3).into_iter().enumerate() {
                if seg.contains(x, y) {
                    return Some(ControlId::LangSeg(idx));
                }
            }
        }
        Page::Ai => {
            if layout.ai_switch_row.contains(x, y) {
                return Some(ControlId::AiSwitch);
            }
            if layout.ai_btn_clear_keys.contains(x, y) {
                return Some(ControlId::AiClearKeysBtn);
            }
            if layout.ai_btn_refresh_models.contains(x, y) {
                return Some(ControlId::AiRefreshModelsBtn);
            }
            if layout.ai_btn_reset_prompt.contains(x, y) {
                return Some(ControlId::AiResetPromptBtn);
            }
            if layout.ai_proxy_switch_row.contains(x, y) {
                return Some(ControlId::AiProxySwitch);
            }
            if layout.ai_btn_test.contains(x, y) {
                return Some(ControlId::AiTestBtn);
            }
            if layout.ai_btn_save.contains(x, y) {
                return Some(ControlId::AiSaveBtn);
            }
            if layout.ai_btn_copy_log.contains(x, y) {
                return Some(ControlId::AiCopyLogBtn);
            }
            if layout.ai_btn_open_log.contains(x, y) {
                return Some(ControlId::AiOpenLogBtn);
            }
        }
        Page::Settings => {
            if layout.mic_selector.contains(x, y) {
                return Some(ControlId::MicSelector);
            }
            if layout.btn_mic_test.contains(x, y) {
                return Some(ControlId::MicTestBtn);
            }
            let switch_ids = [
                ControlId::SwitchLive,
                ControlId::SwitchSound,
                ControlId::SwitchAutostart,
                ControlId::SwitchAutoUpdates,
            ];
            for (row, id) in layout.switch_rows.iter().zip(switch_ids) {
                if row.contains(x, y) {
                    return Some(id);
                }
            }
            if layout.btn_update.contains(x, y) {
                return Some(ControlId::UpdateBtn);
            }
            if layout.btn_release_notes.contains(x, y) {
                return Some(ControlId::ReleaseNotesBtn);
            }
            if layout.btn_import.contains(x, y) {
                return Some(ControlId::ImportBtn);
            }
            if layout.btn_exit.contains(x, y) {
                return Some(ControlId::ExitBtn);
            }
            if layout.btn_minimize.contains(x, y) {
                return Some(ControlId::MinimizeBtn);
            }
        }
    }
    None
}

const HOME_FOCUS_ORDER: [ControlId; 9] = [
    ControlId::NavHome,
    ControlId::NavSettings,
    ControlId::NavAi,
    ControlId::DictateBtn,
    ControlId::DictateCopyBtn,
    ControlId::DictateClearBtn,
    ControlId::HotkeyBtn,
    ControlId::ModeSeg(0),
    ControlId::LangSeg(0),
];

const SETTINGS_FOCUS_ORDER: [ControlId; 12] = [
    ControlId::NavHome,
    ControlId::NavSettings,
    ControlId::NavAi,
    ControlId::MicSelector,
    ControlId::MicTestBtn,
    ControlId::SwitchLive,
    ControlId::SwitchSound,
    ControlId::SwitchAutostart,
    ControlId::SwitchAutoUpdates,
    ControlId::UpdateBtn,
    ControlId::ImportBtn,
    ControlId::MinimizeBtn,
];

const AI_FOCUS_ORDER: [ControlId; 9] = [
    ControlId::NavHome,
    ControlId::NavSettings,
    ControlId::NavAi,
    ControlId::AiSwitch,
    ControlId::AiRefreshModelsBtn,
    ControlId::AiResetPromptBtn,
    ControlId::AiProxySwitch,
    ControlId::AiTestBtn,
    ControlId::AiSaveBtn,
];

pub struct SettingsWindow {
    hwnd: HWND,
    state: Rc<RefCell<SettingsState>>,
}

struct SettingsState {
    hwnd: HWND,
    dpi: u32,
    palette: ThemePalette,
    res: CanvasResources,
    rt: Option<ID2D1HwndRenderTarget>,
    page: Page,
    layout: SettingsLayout,

    config: UserConfig,
    devices: Vec<AudioInputDeviceInfo>,
    mic_testing: bool,
    mic_level_smooth: f32,
    capturing_hotkey: bool,
    capture_held_mods: BTreeSet<ModifierKey>,
    capture_peak_mods: BTreeSet<ModifierKey>,
    capture_any_key_down: bool,
    update_status: UpdateStatus,
    action_tx: Sender<SettingsAction>,

    // DICTATE NOW box state.
    dictate_text: String,
    dictate_status: String,
    dictate_holding: bool,

    hovered: Option<ControlId>,
    pressed: Option<ControlId>,
    focused: Option<ControlId>,
    tracking_mouse: bool,
    switch_anim: [f32; 4],
    anim_timer_active: bool,
    ai_controls_created: bool,
    ai_status: String,
    ai_testing: bool,
    ai_clear_keys: bool,
    ai_models: Vec<String>,
    ai_edit_brush: HBRUSH,
    win_w: f32,
}

impl SettingsState {
    fn switch_targets(&self) -> [f32; 4] {
        [
            if self.config.show_live_text { 1.0 } else { 0.0 },
            if self.config.sound_cues { 1.0 } else { 0.0 },
            if self.config.autostart { 1.0 } else { 0.0 },
            if self.config.ai_correction_enabled { 1.0 } else { 0.0 },
        ]
    }

    fn needs_animation(&self) -> bool {
        if self.mic_testing && self.mic_level_smooth > 0.005 {
            return true;
        }
        let targets = self.switch_targets();
        self.switch_anim
            .iter()
            .zip(targets)
            .any(|(cur, tgt)| (cur - tgt).abs() > 0.01)
    }

    fn sync_anim_timer(&mut self) {
        let need = self.mic_testing || self.needs_animation();
        if need && !self.anim_timer_active && !self.hwnd.0.is_null() {
            unsafe {
                let _ = SetTimer(Some(self.hwnd), TIMER_ANIM_ID, 33, None);
            }
            self.anim_timer_active = true;
        } else if !need && self.anim_timer_active && !self.hwnd.0.is_null() {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_ANIM_ID);
            }
            self.anim_timer_active = false;
        }
    }

    fn invalidate(&self) {
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    fn selected_mic_label(&self) -> String {
        if let Some(id) = self.config.input_device_id.as_deref()
            && let Some(dev) = self.devices.iter().find(|d| d.id == id)
        {
            return dev.name.clone();
        }
        "System default".to_string()
    }

    fn update_btn_info(&self) -> (String, bool) {
        match &self.update_status {
            UpdateStatus::Available(target) => (format!("Update {}", target.tag), true),
            UpdateStatus::Checking { .. } => ("Checking...".to_string(), false),
            UpdateStatus::Downloading { .. } => ("Downloading...".to_string(), false),
            UpdateStatus::WaitingForIdle(_) => ("Waiting...".to_string(), false),
            UpdateStatus::Applying { .. } => ("Restarting...".to_string(), false),
            _ => ("Check".to_string(), true),
        }
    }

    fn refresh_theme(&mut self) {
        self.palette = ThemePalette::for_mode(detect_windows_theme());
        apply_dwm_window_theme(self.hwnd, &self.palette);
        self.invalidate();
    }

    fn focus_order(&self) -> &'static [ControlId] {
        match self.page {
            Page::Home => &HOME_FOCUS_ORDER,
            Page::Settings => &SETTINGS_FOCUS_ORDER,
            Page::Ai => &AI_FOCUS_ORDER,
        }
    }

}

impl SettingsWindow {
    pub fn create(
        initial_config: UserConfig,
        action_tx: Sender<SettingsAction>,
    ) -> Result<Self, String> {
        unsafe {
            let hinst = GetModuleHandleW(None)
                .map_err(|e| format!("GetModuleHandleW failed: {e}"))?;
            let class_w = wide_null(SETTINGS_CLASS);
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(settings_wnd_proc),
                hInstance: hinst.into(),
                hIcon: crate::ui::icon::app_icon(hinst.into()),
                lpszClassName: PCWSTR(class_w.as_ptr()),
                ..Default::default()
            };
            RegisterClassExW(&wc);
    let _ = WM_SIZE;

            let res = CanvasResources::new()?;
            let palette = ThemePalette::for_mode(detect_windows_theme());
            let switch_anim = [
                if initial_config.show_live_text { 1.0 } else { 0.0 },
                if initial_config.sound_cues { 1.0 } else { 0.0 },
                if initial_config.autostart { 1.0 } else { 0.0 },
                if initial_config.ai_correction_enabled { 1.0 } else { 0.0 },
            ];

            let state = Rc::new(RefCell::new(SettingsState {
                hwnd: HWND::default(),
                dpi: 96,
                palette,
                res,
                rt: None,
                page: Page::Home,
                layout: compute_settings_layout(Page::Home),
                config: initial_config,
                devices: list_input_devices(),
                mic_testing: false,
                mic_level_smooth: 0.0,
                capturing_hotkey: false,
                capture_held_mods: BTreeSet::new(),
                capture_peak_mods: BTreeSet::new(),
                capture_any_key_down: false,
                update_status: UpdateStatus::Idle,
                action_tx,
                dictate_text: String::new(),
                dictate_status: String::new(),
                dictate_holding: false,
                hovered: None,
                pressed: None,
                focused: None,
                tracking_mouse: false,
                switch_anim,
                anim_timer_active: false,
                ai_controls_created: false,
                ai_status: String::new(),
                ai_testing: false,
                ai_clear_keys: false,
                ai_models: crate::ai::DEFAULT_MODELS.iter().map(|s| s.to_string()).collect(),
                ai_edit_brush: HBRUSH::default(),
                win_w: WIN_W,
            }));

            let title = wide_null("آوانویس");
            let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_THICKFRAME | WS_CLIPCHILDREN;
            let ex_style = WS_EX_CONTROLPARENT;
            let raw_ptr = Rc::into_raw(state.clone());
            let hwnd = CreateWindowExW(
                ex_style,
                PCWSTR(class_w.as_ptr()),
                PCWSTR(title.as_ptr()),
                style,
                220,
                140,
                480,
                580,
                None,
                None,
                Some(hinst.into()),
                Some(raw_ptr as *const _),
            )
            .map_err(|e| {
                let _ = Rc::from_raw(raw_ptr);
                format!("CreateWindowExW settings failed: {e}")
            })?;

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
            st.devices = list_input_devices();
            st.switch_anim = st.switch_targets();
            st.refresh_theme();
        }
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(self.hwnd);
        }
    }

    pub fn set_ai_status(&self, msg: String) {
        if let Ok(mut st) = self.state.try_borrow_mut() {
            st.ai_status = msg;
            st.invalidate();
        }
    }

    pub fn show_ai_page(&self, config: &UserConfig) {
        self.show(config);
        unsafe {
            let _ = PostMessageW(
                Some(self.hwnd),
                WM_APP_SET_PAGE,
                WPARAM(Page::Ai as usize),
                LPARAM(0),
            );
        }
    }

    pub fn hide(&self) {
        self.stop_capture_and_test();
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    pub fn set_mic_level(&self, level: f32) {
        let mut st = self.state.borrow_mut();
        if st.mic_testing {
            st.mic_level_smooth = smooth_level(st.mic_level_smooth, level);
            st.invalidate();
        }
    }

    pub fn set_mic_test_stopped(&self) {
        let mut st = self.state.borrow_mut();
        st.mic_testing = false;
        st.mic_level_smooth = 0.0;
        st.sync_anim_timer();
        st.invalidate();
    }

    pub fn set_update_status(&self, status: &UpdateStatus) {
        let mut st = self.state.borrow_mut();
        st.update_status = status.clone();
        st.invalidate();
    }

    /// Live partial transcript into the DICTATE NOW box (task §4).
    pub fn set_dictate_partial(&self, text: &str) {
        let mut st = self.state.borrow_mut();
        st.dictate_text = text.to_string();
        st.dictate_status = "Listening...".to_string();
        st.invalidate();
    }

    /// Beam-4 final transcript replaces the partial (task §4).
    pub fn set_dictate_final(&self, text: &str) {
        let mut st = self.state.borrow_mut();
        st.dictate_text = text.to_string();
        st.dictate_status = "Writing... done".to_string();
        st.dictate_holding = false;
        st.invalidate();
    }

    pub fn set_dictate_status(&self, status: &str) {
        let mut st = self.state.borrow_mut();
        st.dictate_status = status.to_string();
        st.dictate_holding = false;
        st.invalidate();
    }

    pub fn dictate_text(&self) -> String {
        self.state.borrow().dictate_text.clone()
    }

    fn stop_capture_and_test(&self) {
        let mut st = self.state.borrow_mut();
        if st.capturing_hotkey {
            st.capturing_hotkey = false;
            Win32KeyboardHook::set_capture_channel(None);
            let _ = HOTKEY_CAPTURE_RX.lock().map(|mut g| *g = None);
        }
        if st.mic_testing {
            st.mic_testing = false;
            st.mic_level_smooth = 0.0;
            let _ = st.action_tx.send(SettingsAction::ToggleMicTest(false));
        }
        st.sync_anim_timer();
        st.invalidate();
    }

    /// Checks очередь захвата новой горячей клавиши (вызывается по тику таймера в UI-потоке).
    pub fn poll_hotkey_capture(&self, rx: &mut Option<crossbeam_channel::Receiver<(u32, bool)>>) {
        let Some(receiver) = rx.as_ref() else {
            return;
        };
        let mut finished = false;
        while let Ok((vk, is_down)) = receiver.try_recv() {
            let mut st = self.state.borrow_mut();
            if !st.capturing_hotkey {
                finished = true;
                break;
            }
            if is_down && vk == VK_ESCAPE {
                st.capturing_hotkey = false;
                st.invalidate();
                finished = true;
                break;
            }
            if let Some(m) = ModifierKey::from_vk(vk) {
                if is_down {
                    st.capture_held_mods.insert(m);
                    st.capture_peak_mods.insert(m);
                    st.capture_any_key_down = true;
                } else {
                    st.capture_held_mods.remove(&m);
                    if st.capture_held_mods.is_empty() && st.capture_any_key_down {
                        let new_binding = HotkeyBinding {
                            modifiers: st.capture_peak_mods.iter().copied().collect(),
                            key: None,
                        }
                        .normalized();
                        if new_binding.is_valid() {
                            st.config.hotkey = new_binding;
                            let _ = st
                                .action_tx
                                .send(SettingsAction::ConfigUpdated(st.config.clone()));
                        }
                        st.capturing_hotkey = false;
                        st.invalidate();
                        finished = true;
                        break;
                    }
                }
            } else if is_down && !is_modifier_vk(vk) {
                let new_binding = HotkeyBinding {
                    modifiers: st.capture_held_mods.iter().copied().collect(),
                    key: Some(vk),
                }
                .normalized();
                if new_binding.is_valid() {
                    st.config.hotkey = new_binding;
                    let _ = st
                        .action_tx
                        .send(SettingsAction::ConfigUpdated(st.config.clone()));
                }
                st.capturing_hotkey = false;
                st.invalidate();
                finished = true;
                break;
            }
        }
        if finished {
            Win32KeyboardHook::set_capture_channel(None);
            *rx = None;
        }
    }
}

impl Drop for SettingsWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn mic_menu_choice(cmd: i32, devices: &[AudioInputDeviceInfo]) -> Option<Option<String>> {
    if cmd == 1 {
        Some(None)
    } else if cmd >= 2 {
        devices
            .get((cmd - 2) as usize)
            .map(|dev| Some(dev.id.clone()))
    } else {
        None
    }
}

/// Shows the modal device menu with no `SettingsState` borrow held: the menu loop
/// re-enters `WM_PAINT`, which borrows the state mutably.
fn show_mic_popup_menu(
    hwnd: HWND,
    dpi: u32,
    selector: RectF,
    devices: &[AudioInputDeviceInfo],
    selected: Option<&str>,
) -> Option<Option<String>> {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return None;
        };
        let def_w = wide_null("System default");
        let def_flag = if selected.is_none() {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING | MF_UNCHECKED
        };
        let _ = AppendMenuW(menu, def_flag, 1, PCWSTR(def_w.as_ptr()));
        for (idx, dev) in devices.iter().enumerate() {
            let w = wide_null(&dev.name);
            let flag = if selected == Some(dev.id.as_str()) {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING | MF_UNCHECKED
            };
            let _ = AppendMenuW(menu, flag, idx + 2, PCWSTR(w.as_ptr()));
        }

        let scale = dpi.max(96) as f32 / 96.0;
        let mut pt = POINT {
            x: (selector.left * scale).round() as i32,
            y: ((selector.bottom + 4.0) * scale).round() as i32,
        };
        let _ = ClientToScreen(hwnd, &mut pt);
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD,
            pt.x,
            pt.y,
            Some(0),
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);

        mic_menu_choice(cmd.0, devices)
    }
}

// ---- AI page native controls (same window, same design system) ----

fn ai_child(
    parent: HWND,
    class: &str,
    style: WINDOW_STYLE,
    rect: RectF,
    dpi: u32,
    id: usize,
) -> HWND {
    let scale = dpi.max(96) as f32 / 96.0;
    let class_w = wide_null(class);
    let empty = wide_null("");
    unsafe {
        CreateWindowExW(
            Default::default(),
            PCWSTR(class_w.as_ptr()),
            PCWSTR(empty.as_ptr()),
            style | WS_CHILD | WS_VISIBLE | WS_TABSTOP,
            (rect.left * scale).round() as i32,
            (rect.top * scale).round() as i32,
            (rect.width() * scale).round() as i32,
            (rect.height() * scale).round() as i32,
            Some(parent),
            Some(HMENU(id as *mut _)),
            None,
            None,
        )
        .unwrap_or_default()
    }
}

fn ai_ctl(hwnd: HWND, id: usize) -> HWND {
    unsafe { GetDlgItem(Some(hwnd), id as i32).unwrap_or_default() }
}

fn ai_get_text(hwnd: HWND, id: usize) -> String {
    unsafe {
        let ctl = ai_ctl(hwnd, id);
        let len = GetWindowTextLengthW(ctl);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let n = GetWindowTextW(ctl, &mut buf);
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }
}

fn ai_set_text(hwnd: HWND, id: usize, text: &str) {
    let w = wide_null(text);
    unsafe {
        let _ = SetWindowTextW(ai_ctl(hwnd, id), PCWSTR(w.as_ptr()));
    }
}

const CB_ADDSTRING: u32 = 0x0143;
const CB_RESETCONTENT: u32 = 0x014B;
const CBS_DROPDOWN: u32 = 0x0002;
const CBS_AUTOHSCROLL: u32 = 0x0040;
const WM_SETFONT: u32 = 0x0030;

fn ai_populate_models(st: &SettingsState) {
    let combo = ai_ctl(st.hwnd, ID_AI_MODEL);
    unsafe {
        SendMessageW(combo, CB_RESETCONTENT, None, None);
        for model in &st.ai_models {
            let w = wide_null(model);
            SendMessageW(combo, CB_ADDSTRING, None, Some(LPARAM(w.as_ptr() as isize)));
        }
    }
    ai_set_text(st.hwnd, ID_AI_MODEL, &st.config.ai_model);
}

fn ai_position_controls(st: &SettingsState) {
    if !st.ai_controls_created {
        return;
    }
    let l = st.layout;
    let scale = st.dpi.max(96) as f32 / 96.0;
    for (id, r) in [
        (ID_AI_BASE_URL, l.ai_base_url_edit),
        (ID_AI_KEYS, l.ai_keys_edit),
        (ID_AI_MODEL, l.ai_model_combo),
        (ID_AI_PROMPT, l.ai_prompt_edit),
        (ID_AI_PROXY_URL, l.ai_proxy_url_edit),
        (ID_AI_PROXY_USER, l.ai_proxy_user_edit),
        (ID_AI_PROXY_PASS, l.ai_proxy_pass_edit),
    ] {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
                ai_ctl(st.hwnd, id),
                None,
                (r.left * scale) as i32,
                (r.top * scale) as i32,
                (r.width() * scale) as i32,
                (r.height() * scale) as i32,
                windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
            );
        }
    }
}

fn ai_ensure_controls(st: &mut SettingsState) {
    if st.ai_controls_created || st.hwnd.0.is_null() {
        return;
    }
    let l = st.layout;
    let dpi = st.dpi;
    let hwnd = st.hwnd;
    let multiline = WINDOW_STYLE((ES_MULTILINE | ES_AUTOVSCROLL) as u32) | WS_VSCROLL;
    let single = WINDOW_STYLE(ES_AUTOHSCROLL as u32);
    ai_child(hwnd, "EDIT", single, l.ai_base_url_edit, dpi, ID_AI_BASE_URL);
    ai_child(hwnd, "EDIT", single, l.ai_keys_edit, dpi, ID_AI_KEYS);
    ai_child(
        hwnd,
        "COMBOBOX",
        WINDOW_STYLE(CBS_DROPDOWN | CBS_AUTOHSCROLL) | WS_VSCROLL,
        l.ai_model_combo,
        dpi,
        ID_AI_MODEL,
    );
    ai_child(hwnd, "EDIT", multiline, l.ai_prompt_edit, dpi, ID_AI_PROMPT);
    ai_child(hwnd, "EDIT", single, l.ai_proxy_url_edit, dpi, ID_AI_PROXY_URL);
    ai_child(hwnd, "EDIT", single, l.ai_proxy_user_edit, dpi, ID_AI_PROXY_USER);
    ai_child(
        hwnd,
        "EDIT",
        WINDOW_STYLE((ES_AUTOHSCROLL | ES_PASSWORD) as u32),
        l.ai_proxy_pass_edit,
        dpi,
        ID_AI_PROXY_PASS,
    );
    // Same font as the rest of the app.
    let height = -((9.5 * dpi.max(96) as f32) / 72.0).round() as i32;
    let face = wide_null("Segoe UI");
    let font = unsafe {
        CreateFontW(
            height.min(-12),
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
            PCWSTR(face.as_ptr()),
        )
    };
    for id in [
        ID_AI_BASE_URL,
        ID_AI_KEYS,
        ID_AI_MODEL,
        ID_AI_PROMPT,
        ID_AI_PROXY_URL,
        ID_AI_PROXY_USER,
        ID_AI_PROXY_PASS,
    ] {
        unsafe {
            SendMessageW(ai_ctl(hwnd, id), WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
        }
    }
    st.ai_controls_created = true;
    ai_sync_controls(st);
}

fn ai_sync_controls(st: &mut SettingsState) {
    if !st.ai_controls_created {
        return;
    }
    ai_set_text(st.hwnd, ID_AI_BASE_URL, &st.config.ai_base_url);
    ai_set_text(st.hwnd, ID_AI_KEYS, "");
    ai_populate_models(st);
    ai_set_text(
        st.hwnd,
        ID_AI_PROMPT,
        &st.config.ai_system_prompt.replace('\n', "\r\n"),
    );
    ai_set_text(st.hwnd, ID_AI_PROXY_URL, &st.config.ai_proxy_url);
    ai_set_text(st.hwnd, ID_AI_PROXY_USER, &st.config.ai_proxy_username);
    ai_set_text(st.hwnd, ID_AI_PROXY_PASS, "");
    st.ai_clear_keys = false;
}

fn ai_set_controls_visible(st: &SettingsState, visible: bool) {
    if !st.ai_controls_created {
        return;
    }
    for id in [
        ID_AI_BASE_URL,
        ID_AI_KEYS,
        ID_AI_MODEL,
        ID_AI_PROMPT,
        ID_AI_PROXY_URL,
        ID_AI_PROXY_USER,
        ID_AI_PROXY_PASS,
    ] {
        unsafe {
            let _ = ShowWindow(ai_ctl(st.hwnd, id), if visible { SW_RESTORE } else { SW_HIDE });
        }
    }
}

fn ai_collect_config(st: &SettingsState) -> Result<UserConfig, String> {
    let mut cfg = st.config.clone();
    cfg.ai_base_url = ai_get_text(st.hwnd, ID_AI_BASE_URL).trim().to_string();
    let new_key = ai_get_text(st.hwnd, ID_AI_KEYS).trim().to_string();
    if st.ai_clear_keys {
        cfg.ai_api_key_encrypted.clear();
    }
    if !new_key.is_empty() {
        cfg.ai_api_key_encrypted = crate::secret::encrypt_secret(&new_key);
    }
    cfg.ai_model = ai_get_text(st.hwnd, ID_AI_MODEL).trim().to_string();
    cfg.ai_system_prompt = ai_get_text(st.hwnd, ID_AI_PROMPT).replace("\r\n", "\n");
    cfg.ai_proxy_url = ai_get_text(st.hwnd, ID_AI_PROXY_URL).trim().to_string();
    cfg.ai_proxy_username = ai_get_text(st.hwnd, ID_AI_PROXY_USER).trim().to_string();
    let pass = ai_get_text(st.hwnd, ID_AI_PROXY_PASS);
    if !pass.is_empty() {
        cfg.ai_proxy_password_encrypted = crate::secret::encrypt_secret(&pass);
    }
    if cfg.ai_proxy_enabled {
        crate::ai::ProxyConfig::parse(
            &cfg.ai_proxy_url,
            &cfg.ai_proxy_username,
            &crate::secret::decrypt_secret(&cfg.ai_proxy_password_encrypted),
        )?;
    }
    Ok(cfg.sanitized())
}

fn ai_proxy_of(cfg: &UserConfig) -> Result<Option<crate::ai::ProxyConfig>, String> {
    if cfg.ai_proxy_enabled {
        Ok(Some(crate::ai::ProxyConfig::parse(
            &cfg.ai_proxy_url,
            &cfg.ai_proxy_username,
            &crate::secret::decrypt_secret(&cfg.ai_proxy_password_encrypted),
        )?))
    } else {
        Ok(None)
    }
}

fn ai_run_test(st: &mut SettingsState) {
    ai_debug("test stage 1: collect config");
    let cfg = match ai_collect_config(st) {
        Ok(c) => c,
        Err(e) => { st.ai_status = e; st.invalidate(); return; }
    };
    let key = crate::secret::decrypt_secret(&cfg.ai_api_key_encrypted);
    ai_debug(format!(
        "test stage 2: base_url={} key={} model={} proxy_enabled={}",
        cfg.ai_base_url, crate::ai::mask_key(&key), cfg.ai_model, cfg.ai_proxy_enabled));
    if key.is_empty() {
        st.ai_status = "اول API Key را وارد و ذخیره کنید.".into();
        st.invalidate();
        return;
    }
    let proxy = match ai_proxy_of(&cfg) {
        Ok(p) => p,
        Err(e) => { st.ai_status = e; st.invalidate(); return; }
    };
    st.ai_testing = true;
    st.ai_status = "در حال تست اتصال…".into();
    st.invalidate();
    let hwnd_raw = st.hwnd.0 as isize;
    std::thread::spawn(move || {
        let started = std::time::Instant::now();
        let chat = crate::ai_transport::post_chat(
            &cfg.ai_base_url, &key, &cfg.ai_model, "فقط بنویس: ok", "سلام",
            proxy.as_ref(), std::time::Duration::from_secs(20));
        let msg = match chat {
            Ok(_) => format!(
                "اتصال سالم است: مدل {} در {:?} جواب داد.",
                cfg.ai_model, started.elapsed()),
            Err(e) => format!("تست ناموفق: {e}"),
        };
        ai_debug(format!("test finished in {:?}: {msg}", started.elapsed()));
        let boxed = Box::into_raw(Box::new(msg));
        unsafe {
            let _ = PostMessageW(Some(HWND(hwnd_raw as *mut _)), WM_APP_AI_RESULT,
                WPARAM(0), LPARAM(boxed as isize));
        }
    });
}

fn ai_refresh_models(st: &mut SettingsState) {
    let cfg = match ai_collect_config(st) {
        Ok(c) => c,
        Err(e) => {
            st.ai_status = e;
            st.invalidate();
            return;
        }
    };
    let key = crate::secret::decrypt_secret(&cfg.ai_api_key_encrypted);
    if key.is_empty() {
        st.ai_models = crate::ai::DEFAULT_MODELS.iter().map(|s| s.to_string()).collect();
        ai_populate_models(st);
        st.ai_status = "کلیدی نیست؛ لیست پیش‌فرض مدل‌ها نشان داده شد.".into();
        st.invalidate();
        return;
    }
    let proxy = match ai_proxy_of(&cfg) {
        Ok(p) => p,
        Err(e) => {
            st.ai_status = e;
            st.invalidate();
            return;
        }
    };
    st.ai_status = "در حال گرفتن لیست مدل‌ها…".into();
    st.invalidate();
    let hwnd_raw = st.hwnd.0 as isize;
    std::thread::spawn(move || {
        ai_debug("refresh models clicked: GET /models");
        let result = crate::ai_transport::fetch_models_openai(
            &cfg.ai_base_url,
            &key,
            proxy.as_ref(),
            std::time::Duration::from_secs(20),
        );
        ai_debug(format!("refresh models result: {}", match &result {
            Ok(m) => format!("ok {} models", m.len()),
            Err(e) => format!("error {e}"),
        }));
        let boxed = Box::into_raw(Box::new(result));
        unsafe {
            let _ = PostMessageW(
                Some(HWND(hwnd_raw as *mut _)),
                WM_APP_AI_MODELS,
                WPARAM(0),
                LPARAM(boxed as isize),
            );
        }
    });
}

fn ai_debug(msg: impl Into<String>) {
    crate::storage::logger::log_event(
        crate::storage::logger::LogLevel::Info,
        "ai-debug",
        msg.into(),
    );
}

fn activate_control(st: &mut SettingsState, id: ControlId) {
    ai_debug(format!("button activated: {id:?} page={:?}", st.page));
    match id {
        ControlId::NavHome | ControlId::NavSettings | ControlId::NavAi => {
            let page = match id {
                ControlId::NavSettings => Page::Settings,
                ControlId::NavAi => Page::Ai,
                _ => Page::Home,
            };
            let _ = unsafe { PostMessageW(Some(st.hwnd), WM_APP_SET_PAGE, WPARAM(page as usize), LPARAM(0)) };
        }
        // Keyboard activation of Hold-to-Talk toggles a hold cycle.
        ControlId::DictateBtn => {
            if !st.dictate_holding {
                st.dictate_holding = true;
                st.dictate_status = "Listening...".to_string();
                let _ = st.action_tx.send(SettingsAction::DictateHold(true));
            } else {
                st.dictate_holding = false;
                st.dictate_status = "Writing...".to_string();
                let _ = st.action_tx.send(SettingsAction::DictateHold(false));
            }
            st.invalidate();
        }
        ControlId::DictateCopyBtn => {
            if !st.dictate_text.trim().is_empty() {
                let _ = st.action_tx.send(SettingsAction::DictateCopy);
            }
        }
        ControlId::DictateClearBtn => {
            st.dictate_text.clear();
            st.dictate_status.clear();
            st.invalidate();
        }
        ControlId::HotkeyBtn => {
            if !st.capturing_hotkey {
                st.capturing_hotkey = true;
                st.capture_held_mods.clear();
                st.capture_peak_mods.clear();
                st.capture_any_key_down = false;
                let (tx, rx) = unbounded();
                Win32KeyboardHook::set_capture_channel(Some(tx));
                let _ = HOTKEY_CAPTURE_RX.lock().map(|mut g| *g = Some(rx));
            } else {
                st.capturing_hotkey = false;
                Win32KeyboardHook::set_capture_channel(None);
                let _ = HOTKEY_CAPTURE_RX.lock().map(|mut g| *g = None);
            }
            st.invalidate();
        }
        ControlId::ModeSeg(idx) => {
            if let Some(&mode) = TriggerMode::all().get(idx)
                && st.config.trigger_mode != mode
            {
                st.config.trigger_mode = mode;
                let _ = st
                    .action_tx
                    .send(SettingsAction::ConfigUpdated(st.config.clone()));
                st.invalidate();
            }
        }
        ControlId::LangSeg(idx) => {
            if let Some(&lang) = LanguageMode::all().get(idx)
                && st.config.language_mode != lang
            {
                st.config.language_mode = lang;
                let _ = st
                    .action_tx
                    .send(SettingsAction::ConfigUpdated(st.config.clone()));
                st.invalidate();
            }
        }
        ControlId::MicSelector => {
            let _ = unsafe { PostMessageW(Some(st.hwnd), WM_APP_MIC_MENU, WPARAM(0), LPARAM(0)) };
        }
        ControlId::MicTestBtn => {
            st.mic_testing = !st.mic_testing;
            if !st.mic_testing {
                st.mic_level_smooth = 0.0;
            }
            let _ = st
                .action_tx
                .send(SettingsAction::ToggleMicTest(st.mic_testing));
            st.sync_anim_timer();
            st.invalidate();
        }
        ControlId::SwitchLive => {
            st.config.show_live_text = !st.config.show_live_text;
            let _ = st
                .action_tx
                .send(SettingsAction::ConfigUpdated(st.config.clone()));
            st.sync_anim_timer();
            st.invalidate();
        }
        ControlId::SwitchSound => {
            st.config.sound_cues = !st.config.sound_cues;
            let _ = st
                .action_tx
                .send(SettingsAction::ConfigUpdated(st.config.clone()));
            st.sync_anim_timer();
            st.invalidate();
        }
        ControlId::SwitchAutostart => {
            st.config.autostart = !st.config.autostart;
            let _ = st
                .action_tx
                .send(SettingsAction::ConfigUpdated(st.config.clone()));
            st.sync_anim_timer();
            st.invalidate();
        }
        ControlId::SwitchAutoUpdates => {
            st.config.ai_correction_enabled = !st.config.ai_correction_enabled;
            let _ = st
                .action_tx
                .send(SettingsAction::ConfigUpdated(st.config.clone()));
            st.sync_anim_timer();
            st.invalidate();
        }
        ControlId::UpdateBtn | ControlId::ReleaseNotesBtn => {
            let _ = unsafe {
                PostMessageW(Some(st.hwnd), WM_APP_SET_PAGE, WPARAM(Page::Ai as usize), LPARAM(0))
            };
        }
        ControlId::AiSwitch => {
            st.config.ai_correction_enabled = !st.config.ai_correction_enabled;
            let _ = st.action_tx.send(SettingsAction::ConfigUpdated(st.config.clone()));
            st.invalidate();
        }
        ControlId::AiProxySwitch => {
            st.config.ai_proxy_enabled = !st.config.ai_proxy_enabled;
            let _ = st.action_tx.send(SettingsAction::ConfigUpdated(st.config.clone()));
            st.invalidate();
        }
        ControlId::AiClearKeysBtn => {
            st.ai_clear_keys = true;
            st.ai_status = "کلیدها با ذخیره حذف می‌شوند.".into();
            st.invalidate();
        }
        ControlId::AiResetPromptBtn => {
            ai_set_text(
                st.hwnd,
                ID_AI_PROMPT,
                &crate::ai::DEFAULT_SYSTEM_PROMPT.replace('\n', "\r\n"),
            );
        }
        ControlId::AiRefreshModelsBtn => ai_refresh_models(st),
        ControlId::AiTestBtn => {
            ai_debug("test button clicked");
            ai_run_test(st);
        }
        ControlId::AiCopyLogBtn => {
            ai_debug("copy log button clicked");
            let text = crate::storage::paths::log_file_path()
                .ok()
                .and_then(|p| std::fs::read_to_string(p).ok())
                .unwrap_or_default();
            let tail: String = text.lines().rev().take(300).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
            match crate::clipboard::paste::copy_text_to_clipboard(&tail) {
                Ok(()) => st.ai_status = "لاگ کپی شد؛ در چت paste کنید.".into(),
                Err(e) => st.ai_status = format!("کپی لاگ نشد: {e}"),
            }
            st.invalidate();
        }
        ControlId::AiOpenLogBtn => {
            ai_debug("open log folder button clicked");
            if let Ok(path) = crate::storage::paths::log_file_path() {
                if let Some(dir) = path.parent().map(|d| d.display().to_string()) {
                    std::thread::spawn(move || {
                        let _ = crate::update::transport::open_url_in_browser(&dir);
                    });
                }
            }
            st.ai_status = "پوشه‌ی لاگ باز شد.".into();
            st.invalidate();
        }
        ControlId::AiSaveBtn => {
            ai_debug("save button clicked");
            match ai_collect_config(st) {
            Ok(cfg) => {
                st.config = cfg.clone();
                st.ai_clear_keys = false;
                let _ = st.action_tx.send(SettingsAction::ConfigUpdated(cfg));
                ai_set_text(st.hwnd, ID_AI_KEYS, "");
                ai_set_text(st.hwnd, ID_AI_PROXY_PASS, "");
                ai_debug(format!(
                    "save ok keys={} model={} proxy_enabled={} proxy_url={}",
                    1,
                    st.config.ai_model,
                    st.config.ai_proxy_enabled,
                    st.config.ai_proxy_url
                ));
                st.ai_status = "ذخیره شد.".into();
                st.invalidate();
            }
            Err(e) => {
                ai_debug(format!("save failed: {e}"));
                st.ai_status = e;
                st.invalidate();
            }
            }
        }
        ControlId::ImportBtn => {
            let _ = st.action_tx.send(SettingsAction::OpenImport);
        }
        ControlId::ExitBtn => {
            let _ = st.action_tx.send(SettingsAction::ExitRequested);
        }
        ControlId::MinimizeBtn => {
            let _ = st.action_tx.send(SettingsAction::MinimizedToTray);
        }
    }
}

struct NavVisual {
    active: bool,
    hovered: bool,
    focused: bool,
}

fn draw_nav_item(
    rt: &ID2D1HwndRenderTarget,
    res: &CanvasResources,
    rect: RectF,
    label: &str,
    icon: IconKind,
    visual: NavVisual,
    palette: &ThemePalette,
) {
    let col = if visual.active {
        palette.accent
    } else {
        palette.text_secondary
    };
    if visual.active {
        if let Some(b) = brush(rt, palette.accent) {
            let bar = RectF::xywh(rect.left, rect.top + 12.0, 3.0, rect.height() - 24.0);
            unsafe { rt.FillRoundedRectangle(&bar.rounded(1.5), &b) };
        }
    } else if visual.hovered && let Some(b) = brush(rt, palette.subtle_bg.with_alpha(0.65)) {
        unsafe { rt.FillRoundedRectangle(&rect.inset(4.0, 4.0).rounded(CONTROL_RADIUS), &b) };
    }
    let cx = (rect.left + rect.right) * 0.5;
    draw_icon(rt, res, icon, cx, rect.top + 22.0, 16.0, col);
    draw_text(
        rt,
        label,
        &res.fmt_caption_center,
        RectF::xywh(rect.left + 4.0, rect.top + 38.0, rect.width() - 8.0, 16.0),
        col,
    );
    if visual.focused {
        draw_focus_ring(rt, rect.inset(4.0, 4.0), CONTROL_RADIUS, palette);
    }
}

fn paint_settings(st: &mut SettingsState) {
    if st.rt.is_none() {
        let Ok(rt) = st.res.create_hwnd_target(st.hwnd, st.dpi as f32) else {
            return;
        };
        st.rt = Some(rt);
    }
    let Some(rt) = st.rt.as_ref() else {
        return;
    };

    let p = st.palette;
    let l = st.layout;
    let res = &st.res;

    unsafe {
        rt.BeginDraw();
        rt.Clear(Some(&d2d_color(p.window_bg)));

        // Left navigation rail (Fluent 2 / PC Manager shell).
        if let Some(rail_bg) = brush(rt, p.subtle_bg.with_alpha(0.35)) {
            rt.FillRectangle(
                &RectF::xywh(0.0, 0.0, RAIL_W, st.page.height()).to_d2d(),
                &rail_bg,
            );
        }
        draw_nav_item(
            rt, res, l.rail_home, "Home", IconKind::Home,
            NavVisual {
                active: st.page == Page::Home,
                hovered: st.hovered == Some(ControlId::NavHome),
                focused: st.focused == Some(ControlId::NavHome),
            },
            &p,
        );
        draw_nav_item(
            rt, res, l.rail_settings, "تنظیمات", IconKind::Settings,
            NavVisual {
                active: st.page == Page::Settings,
                hovered: st.hovered == Some(ControlId::NavSettings),
                focused: st.focused == Some(ControlId::NavSettings),
            },
            &p,
        );
        draw_nav_item(
            rt, res, l.rail_ai, "هوش مصنوعی", IconKind::Settings,
            NavVisual {
                active: st.page == Page::Ai,
                hovered: st.hovered == Some(ControlId::NavAi),
                focused: st.focused == Some(ControlId::NavAi),
            },
            &p,
        );
        draw_text(rt, st.page.title(), &res.fmt_title, l.page_title, p.text_primary);

        match st.page {
            Page::Home => {
        // Dictate now card (in-app dictation, bypasses hotkey/tray — task §1-2)
        draw_card(rt, l.card_dictate, SettingsLayoutMetrics::CARD_RADIUS, &p);
        let sec0 = RectF::xywh(l.card_dictate.left + 12.0, l.card_dictate.top + 8.0, 200.0, 16.0);
        draw_text(rt, "همین حالا دیکته کن", &res.fmt_section, sec0, p.text_secondary);

        draw_button(
            rt,
            res,
            l.btn_dictate,
            if st.dictate_holding { "Listening..." } else { "Hold to talk" },
            ButtonStyle::Primary,
            st.hovered == Some(ControlId::DictateBtn),
            st.pressed == Some(ControlId::DictateBtn),
            st.focused == Some(ControlId::DictateBtn),
            false,
            None,
            &p,
        );
        draw_button(
            rt,
            res,
            l.btn_dictate_copy,
            "Copy",
            ButtonStyle::Secondary,
            st.hovered == Some(ControlId::DictateCopyBtn),
            st.pressed == Some(ControlId::DictateCopyBtn),
            st.focused == Some(ControlId::DictateCopyBtn),
            st.dictate_text.trim().is_empty() || st.dictate_holding,
            None,
            &p,
        );
        draw_button(
            rt,
            res,
            l.btn_dictate_clear,
            "Clear",
            ButtonStyle::Secondary,
            st.hovered == Some(ControlId::DictateClearBtn),
            st.pressed == Some(ControlId::DictateClearBtn),
            st.focused == Some(ControlId::DictateClearBtn),
            false,
            None,
            &p,
        );

        // Transcript box (readonly display, wrapped text)
        if let Some(box_brush) = brush(rt, p.subtle_bg) {
            rt.FillRoundedRectangle(&l.dictate_box.rounded(CONTROL_RADIUS), &box_brush);
        }
        let box_text = if st.dictate_text.trim().is_empty() {
            "Hold the button and speak Persian...".to_string()
        } else {
            st.dictate_text.clone()
        };
        let box_col = if st.dictate_text.trim().is_empty() {
            p.text_muted
        } else {
            p.text_primary
        };
        draw_text(
            rt,
            &box_text,
            &res.fmt_body,
            RectF::xywh(l.dictate_box.left + 8.0, l.dictate_box.top + 4.0, l.dictate_box.width() - 16.0, l.dictate_box.height() - 8.0),
            box_col,
        );
        if !st.dictate_status.is_empty() {
            draw_text(rt, &st.dictate_status, &res.fmt_caption, l.dictate_status, p.text_secondary);
        }

        // Карточка 1: Dictation
        draw_card(rt, l.card_dictation, SettingsLayoutMetrics::CARD_RADIUS, &p);
        let sec1 = RectF::xywh(l.card_dictation.left + 12.0, l.card_dictation.top + 8.0, 200.0, 16.0);
        draw_text(rt, "دیکته", &res.fmt_section, sec1, p.text_secondary);

        draw_text(
            rt,
            "شورت‌کات",
            &res.fmt_body,
            RectF::xywh(l.card_dictation.left + 12.0, l.btn_hotkey.top, 70.0, l.btn_hotkey.height()),
            p.text_secondary,
        );
        let caps = hotkey_keycaps(&st.config.hotkey);
        draw_keycaps(
            rt,
            res,
            RectF::xywh(
                l.keycaps_start_x,
                l.keycaps_cy - 14.0,
                (l.keycaps_max_right - l.keycaps_start_x).max(60.0),
                28.0,
            ),
            &caps,
            st.capturing_hotkey,
            &p,
        );
        draw_button(
            rt,
            res,
            l.btn_hotkey,
            if st.capturing_hotkey { "Cancel (Esc)" } else { "Change..." },
            ButtonStyle::Secondary,
            st.hovered == Some(ControlId::HotkeyBtn),
            st.pressed == Some(ControlId::HotkeyBtn),
            st.focused == Some(ControlId::HotkeyBtn),
            false,
            None,
            &p,
        );

        draw_text(
            rt,
            "حالت",
            &res.fmt_body,
            RectF::xywh(l.card_dictation.left + 12.0, l.seg_mode.top, 70.0, l.seg_mode.height()),
            p.text_secondary,
        );
        let mode_labels = [
            trigger_mode_segment_label(TriggerMode::Hybrid),
            trigger_mode_segment_label(TriggerMode::PushToTalk),
            trigger_mode_segment_label(TriggerMode::Toggle),
        ];
        let mode_idx = TriggerMode::all()
            .iter()
            .position(|&m| m == st.config.trigger_mode)
            .unwrap_or(0);
        let hovered_mode = match st.hovered {
            Some(ControlId::ModeSeg(i)) => Some(i),
            _ => None,
        };
        draw_segmented(
            rt,
            res,
            l.seg_mode,
            &mode_labels,
            mode_idx,
            hovered_mode,
            matches!(st.focused, Some(ControlId::ModeSeg(_))),
            false,
            &p,
        );

        draw_text(
            rt,
            "زبان",
            &res.fmt_body,
            RectF::xywh(l.card_dictation.left + 12.0, l.seg_lang.top, 70.0, l.seg_lang.height()),
            p.text_secondary,
        );
        let lang_labels = [
            language_segment_label(LanguageMode::Auto),
            language_segment_label(LanguageMode::Fa),
            language_segment_label(LanguageMode::En),
        ];
        let lang_idx = LanguageMode::all()
            .iter()
            .position(|&lang| lang == st.config.language_mode)
            .unwrap_or(0);
        let hovered_lang = match st.hovered {
            Some(ControlId::LangSeg(i)) => Some(i),
            _ => None,
        };
        draw_segmented(
            rt,
            res,
            l.seg_lang,
            &lang_labels,
            lang_idx,
            hovered_lang,
            matches!(st.focused, Some(ControlId::LangSeg(_))),
            false,
            &p,
        );

            }
            Page::Ai => {
        draw_card(rt, l.card_ai, SettingsLayoutMetrics::CARD_RADIUS, &p);
        draw_text(rt, "اصلاح AI (OpenAI-compatible)", &res.fmt_section, RectF::xywh(l.card_ai.left + 12.0, l.ai_switch_row.top, 220.0, 25.0), p.text_primary);
        draw_switch(rt, l.ai_switch, if st.config.ai_correction_enabled { 1.0 } else { 0.0 }, st.hovered == Some(ControlId::AiSwitch), st.focused == Some(ControlId::AiSwitch), &p);
        draw_text(rt, "Base URL و API Key (خالی = کلید قبلی می‌ماند)", &res.fmt_caption, RectF::xywh(l.ai_keys_edit.left, 96.0, l.ai_keys_edit.width(), 18.0), p.text_secondary);
        let masked: Vec<String> = vec![crate::ai::mask_key(&crate::secret::decrypt_secret(&st.config.ai_api_key_encrypted))];
        let keys_status = if st.ai_clear_keys {
            "کلیدها با ذخیره حذف می‌شوند.".to_string()
        } else if masked.is_empty() {
            "کلیدی ذخیره نشده است.".to_string()
        } else {
            format!("ذخیره‌شده ({}): {}", masked.len(), masked.join(" ، "))
        };
        draw_text(rt, &keys_status, &res.fmt_caption, l.ai_keys_status, p.text_secondary);
        draw_button(rt, res, l.ai_btn_clear_keys, "حذف کلیدها", ButtonStyle::Subtle, st.hovered == Some(ControlId::AiClearKeysBtn), st.pressed == Some(ControlId::AiClearKeysBtn), st.focused == Some(ControlId::AiClearKeysBtn), false, None, &p);
        draw_text(rt, "مدل (از لیست انتخاب کنید یا دستی بنویسید)", &res.fmt_caption, RectF::xywh(l.ai_model_combo.left, 204.0, 320.0, 18.0), p.text_secondary);
        draw_button(rt, res, l.ai_btn_refresh_models, "تازه‌سازی لیست", ButtonStyle::Secondary, st.hovered == Some(ControlId::AiRefreshModelsBtn), st.pressed == Some(ControlId::AiRefreshModelsBtn), st.focused == Some(ControlId::AiRefreshModelsBtn), false, None, &p);
        draw_text(rt, "سیستم‌پرامپت اصلاح", &res.fmt_caption, RectF::xywh(l.ai_prompt_edit.left, 262.0, 220.0, 18.0), p.text_secondary);
        draw_button(rt, res, l.ai_btn_reset_prompt, "برگرداندن پرامپت پیش‌فرض", ButtonStyle::Subtle, st.hovered == Some(ControlId::AiResetPromptBtn), st.pressed == Some(ControlId::AiResetPromptBtn), st.focused == Some(ControlId::AiResetPromptBtn), false, None, &p);

        draw_card(rt, l.card_proxy, SettingsLayoutMetrics::CARD_RADIUS, &p);
        draw_text(rt, "پروکسی برای API", &res.fmt_section, RectF::xywh(l.card_proxy.left + 12.0, l.ai_proxy_switch_row.top, 220.0, 25.0), p.text_primary);
        draw_switch(rt, l.ai_proxy_switch, if st.config.ai_proxy_enabled { 1.0 } else { 0.0 }, st.hovered == Some(ControlId::AiProxySwitch), st.focused == Some(ControlId::AiProxySwitch), &p);
        draw_text(rt, "آدرس پروکسی (socks5://127.0.0.1:1080 یا http://host:8080)", &res.fmt_caption, RectF::xywh(l.ai_proxy_url_edit.left, 520.0, l.ai_proxy_url_edit.width(), 18.0), p.text_secondary);
        draw_text(rt, "نام کاربری", &res.fmt_caption, RectF::xywh(l.ai_proxy_user_edit.left, 574.0, 120.0, 18.0), p.text_secondary);
        draw_text(rt, "رمز (خالی = بدون تغییر)", &res.fmt_caption, RectF::xywh(l.ai_proxy_pass_edit.left, 574.0, 180.0, 18.0), p.text_secondary);

        draw_button(rt, res, l.ai_btn_test, if st.ai_testing { "در حال تست…" } else { "تست اتصال" }, ButtonStyle::Secondary, st.hovered == Some(ControlId::AiTestBtn), st.pressed == Some(ControlId::AiTestBtn), st.focused == Some(ControlId::AiTestBtn), false, None, &p);
        draw_button(rt, res, l.ai_btn_save, "ذخیره", ButtonStyle::Primary, st.hovered == Some(ControlId::AiSaveBtn), st.pressed == Some(ControlId::AiSaveBtn), st.focused == Some(ControlId::AiSaveBtn), false, None, &p);
        draw_text(rt, &st.ai_status, &res.fmt_caption, l.ai_status, p.text_secondary);
            }
            Page::Settings => {
        // Microphone card
        draw_card(rt, l.card_mic, SettingsLayoutMetrics::CARD_RADIUS, &p);
        let sec2 = RectF::xywh(l.card_mic.left + 12.0, l.card_mic.top + 8.0, 200.0, 16.0);
        draw_text(rt, "میکروفون", &res.fmt_section, sec2, p.text_secondary);

        let mic_name = st.selected_mic_label();
        draw_selector(
            rt,
            res,
            l.mic_selector,
            &mic_name,
            st.hovered == Some(ControlId::MicSelector),
            st.focused == Some(ControlId::MicSelector),
            &p,
        );

        draw_text(
            rt,
            "سطح صدا",
            &res.fmt_body,
            RectF::xywh(l.card_mic.left + 12.0, l.btn_mic_test.top, 58.0, l.btn_mic_test.height()),
            p.text_secondary,
        );
        draw_vu_meter(rt, l.vu_meter, st.mic_level_smooth, st.mic_testing, &p);
        draw_button(
            rt,
            res,
            l.btn_mic_test,
            if st.mic_testing { "Stop" } else { "Test" },
            if st.mic_testing {
                ButtonStyle::Primary
            } else {
                ButtonStyle::Secondary
            },
            st.hovered == Some(ControlId::MicTestBtn),
            st.pressed == Some(ControlId::MicTestBtn),
            st.focused == Some(ControlId::MicTestBtn),
            false,
            None,
            &p,
        );

        // Карточка 3: Система и обновления
        draw_card(rt, l.card_system, SettingsLayoutMetrics::CARD_RADIUS, &p);
        let sec3 = RectF::xywh(l.card_system.left + 12.0, l.card_system.top + 8.0, 240.0, 16.0);
        draw_text(rt, "سیستم", &res.fmt_section, sec3, p.text_secondary);

        let switch_labels = [
            "متن زنده هنگام ضبط",
            "صدای شروع و پایان ضبط",
            "اجرای خودکار با ویندوز",
            "اصلاح AI (OpenAI-compatible)",
        ];
        let switch_ids = [
            ControlId::SwitchLive,
            ControlId::SwitchSound,
            ControlId::SwitchAutostart,
            ControlId::SwitchAutoUpdates,
        ];
        for i in 0..4 {
            let row = l.switch_rows[i];
            let label_r = RectF {
                left: row.left,
                top: row.top,
                right: l.switches[i].left - 10.0,
                bottom: row.bottom,
            };
            let hovered = st.hovered == Some(switch_ids[i]);
            let focused = st.focused == Some(switch_ids[i]);
            draw_text(
                rt,
                switch_labels[i],
                &res.fmt_body,
                label_r,
                p.text_primary,
            );
            draw_switch(rt, l.switches[i], st.switch_anim[i], hovered, focused, &p);
        }

        if let Some(div_b) = brush(rt, p.border) {
            let div_r = RectF::xywh(
                l.card_system.left + 12.0,
                l.divider_y,
                l.card_system.width() - 24.0,
                1.0,
            );
            rt.FillRectangle(&div_r.to_d2d(), &div_b);
        }

        let status_txt = if st.config.ai_correction_enabled {
            "اصلاح AI روشن است".to_string()
        } else {
            "اصلاح AI خاموش است".to_string()
        };
        draw_text(rt, &status_txt, &res.fmt_caption, l.update_status, p.text_secondary);

        // Real resolved data paths (small grey) — task: prove where files go.
        {
            let status = crate::storage::paths::app_data_dir_status();
            let paths_txt = if status.used_fallback {
                format!(
                    "Data: {} (TEMP fallback; primary {} failed)",
                    status.effective.display(),
                    status.primary.display()
                )
            } else {
                format!("Data: {}", status.effective.display())
            };
            draw_text(rt, &paths_txt, &res.fmt_caption, l.paths_line, p.text_muted);
        }

        let upd_label = "تنظیمات اصلاح AI...".to_string();
        let upd_enabled = true;
        let upd_style = ButtonStyle::Subtle;
        draw_button(
            rt,
            res,
            l.btn_update,
            &upd_label,
            upd_style,
            st.hovered == Some(ControlId::UpdateBtn),
            st.pressed == Some(ControlId::UpdateBtn),
            st.focused == Some(ControlId::UpdateBtn),
            !upd_enabled,
            None,
            &p,
        );
        draw_button(
            rt,
            res,
            l.btn_release_notes,
            "کلیدها و پروکسی",
            ButtonStyle::Subtle,
            st.hovered == Some(ControlId::ReleaseNotesBtn),
            st.pressed == Some(ControlId::ReleaseNotesBtn),
            st.focused == Some(ControlId::ReleaseNotesBtn),
            false,
            None,
            &p,
        );

        // Command bar
        draw_button(
            rt,
            res,
            l.btn_import,
            "فایل به متن...",
            ButtonStyle::Secondary,
            st.hovered == Some(ControlId::ImportBtn),
            st.pressed == Some(ControlId::ImportBtn),
            st.focused == Some(ControlId::ImportBtn),
            false,
            Some(IconKind::AudioFile),
            &p,
        );
        draw_button(
            rt,
            res,
            l.btn_exit,
            "Quit",
            ButtonStyle::GhostDanger,
            st.hovered == Some(ControlId::ExitBtn),
            st.pressed == Some(ControlId::ExitBtn),
            st.focused == Some(ControlId::ExitBtn),
            false,
            None,
            &p,
        );
        draw_button(
            rt,
            res,
            l.btn_minimize,
            "Minimize",
            ButtonStyle::Primary,
            st.hovered == Some(ControlId::MinimizeBtn),
            st.pressed == Some(ControlId::MinimizeBtn),
            st.focused == Some(ControlId::MinimizeBtn),
            false,
            None,
            &p,
        );
            }
        }

        let hr = rt.EndDraw(None, None);
        if hr == Err(D2DERR_RECREATE_TARGET.into()) {
            st.rt = None;
        }
    }
}

fn dip_coords(lparam: LPARAM, dpi: u32) -> (f32, f32) {
    let x_px = (lparam.0 & 0xFFFF) as i16 as f32;
    let y_px = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
    let scale = dpi.max(96) as f32 / 96.0;
    (x_px / scale, y_px / scale)
}

unsafe extern "system" fn settings_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match msg {
            WM_CREATE => {
                let cs = &*(lparam.0 as *const CREATESTRUCTW);
                let state_ptr = cs.lpCreateParams as *const RefCell<SettingsState>;
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);

                let dpi = GetDpiForWindow(hwnd).max(96);
                let state_rc = Rc::from_raw(state_ptr);
                let state_clone = state_rc.clone();
                let _ = Rc::into_raw(state_rc);

                {
                    let mut st = state_clone.borrow_mut();
                    st.hwnd = hwnd;
                    st.dpi = dpi;
                    apply_dwm_window_theme(hwnd, &st.palette);
                    DragAcceptFiles(hwnd, true);
                }

                let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_THICKFRAME | WS_CLIPCHILDREN;
                let (win_w, win_h) = scaled_window_size(
                    WIN_W,
                    Page::Home.height(),
                    style,
                    WS_EX_CONTROLPARENT,
                    dpi,
                );
                let _ = SetWindowPos(hwnd, None, 0, 0, win_w, win_h, SWP_NOMOVE | SWP_NOZORDER);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<SettingsState>;
                if let Some(rc) = ptr.as_ref() {
                    paint_settings(&mut rc.borrow_mut());
                }
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_SIZE => {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<SettingsState>;
                if let Some(rc) = ptr.as_ref() {
                    if let Ok(mut st) = rc.try_borrow_mut() {
                        let w = (lparam.0 & 0xFFFF) as u32;
                        let h = ((lparam.0 >> 16) & 0xFFFF) as u32;
                        if let Some(rt) = st.rt.as_ref()
                            && w > 0
                            && h > 0
                        {
                            let _ = rt.Resize(&D2D_SIZE_U { width: w, height: h });
                        }
                        if w > 0 {
                            st.win_w = w as f32 * 96.0 / st.dpi.max(96) as f32;
                            st.layout = compute_settings_layout_w(st.page, st.win_w);
                            ai_position_controls(&st);
                        }
                        st.invalidate();
                    }
                }
                LRESULT(0)
            }
            WM_DPICHANGED => {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<SettingsState>;
                if let Some(rc) = ptr.as_ref() {
                    let mut st = rc.borrow_mut();
                    let new_dpi = (wparam.0 & 0xFFFF) as u32;
                    st.dpi = new_dpi.max(96);
                    if let Some(rt) = st.rt.as_ref() {
                        rt.SetDpi(st.dpi as f32, st.dpi as f32);
                    }
                    st.invalidate();
                }
                LRESULT(0)
            }
            WM_SETTINGCHANGE => {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<SettingsState>;
                if let Some(rc) = ptr.as_ref() {
                    rc.borrow_mut().refresh_theme();
                }
                LRESULT(0)
            }
            WM_APP_SET_PAGE => {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<SettingsState>;
                if let Some(rc) = ptr.as_ref() {
                    let target = if wparam.0 == Page::Settings as usize {
                        Page::Settings
                    } else if wparam.0 == Page::Ai as usize {
                        Page::Ai
                    } else {
                        Page::Home
                    };
                    let (hwnd, dpi, current) = {
                        let st = rc.borrow();
                        (st.hwnd, st.dpi, st.page)
                    };
                    if current != target {
                        // Resize with no state borrow held: SetWindowPos sends WM_SIZE,
                        // which borrows the state.
                        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_THICKFRAME | WS_CLIPCHILDREN;
                        let (w, h) = scaled_window_size(
                            WIN_W,
                            target.height(),
                            style,
                            WS_EX_CONTROLPARENT,
                            dpi,
                        );
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            0,
                            0,
                            w,
                            h,
                            SWP_NOMOVE | SWP_NOZORDER,
                        );
                        let title = wide_null("آوانویس");
                        let _ = SetWindowTextW(hwnd, PCWSTR(title.as_ptr()));
                        if let Ok(mut st) = rc.try_borrow_mut() {
                            st.page = target;
                            st.layout = compute_settings_layout(target);
                            st.hovered = None;
                            st.pressed = None;
                            st.focused = None;
                            if target == Page::Ai {
                                crate::storage::logger::log_event(crate::storage::logger::LogLevel::Info, "ai-page", "opening AI settings page");
                                ai_ensure_controls(&mut st);
                                crate::storage::logger::log_event(crate::storage::logger::LogLevel::Info, "ai-page", "AI settings controls ready");
                                ai_sync_controls(&mut st);
                                ai_set_controls_visible(&st, true);
                            } else {
                                ai_set_controls_visible(&st, false);
                            }
                            st.invalidate();
                        }
                    }
                }
                LRESULT(0)
            }
            WM_APP_AI_RESULT => {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<SettingsState>;
                if let Some(rc) = ptr.as_ref() {
                    let boxed = Box::from_raw(lparam.0 as *mut String);
                    let mut st = rc.borrow_mut();
                    st.ai_testing = false;
                    st.ai_status = *boxed;
                    st.invalidate();
                }
                LRESULT(0)
            }
            WM_APP_AI_MODELS => {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<SettingsState>;
                if let Some(rc) = ptr.as_ref() {
                    let boxed = Box::from_raw(lparam.0 as *mut Result<Vec<String>, String>);
                    let mut st = rc.borrow_mut();
                    match *boxed {
                        Ok(models) => {
                            st.ai_status = format!("{} مدل گرفته شد.", models.len());
                            st.ai_models = models;
                        }
                        Err(e) => {
                            st.ai_models = crate::ai::DEFAULT_MODELS
                                .iter()
                                .map(|s| s.to_string())
                                .collect();
                            st.ai_status =
                                format!("گرفتن لیست مدل نشد ({e})؛ لیست پیش‌فرض نشان داده شد.");
                        }
                    }
                    ai_populate_models(&st);
                    st.invalidate();
                }
                LRESULT(0)
            }
            WM_CTLCOLOREDIT => {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<SettingsState>;
                if let Some(rc) = ptr.as_ref() {
                    let Ok(mut st) = rc.try_borrow_mut() else {
                        return DefWindowProcW(hwnd, msg, wparam, lparam);
                    };
                    let hdc = windows::Win32::Graphics::Gdi::HDC(wparam.0 as *mut _);
                    let _ = SetTextColor(hdc, windows::Win32::Foundation::COLORREF(st.palette.text_primary.to_colorref()));
                    let _ = SetBkColor(hdc, windows::Win32::Foundation::COLORREF(st.palette.subtle_bg.to_colorref()));
                    if st.ai_edit_brush.0.is_null() {
                        st.ai_edit_brush =
                            CreateSolidBrush(windows::Win32::Foundation::COLORREF(st.palette.subtle_bg.to_colorref()));
                    }
                    return LRESULT(st.ai_edit_brush.0 as isize);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_APP_MIC_MENU => {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<SettingsState>;
                if let Some(rc) = ptr.as_ref() {
                    let (hwnd, dpi, selector, devices, selected, tx) = {
                        let st = rc.borrow();
                        (
                            st.hwnd,
                            st.dpi,
                            st.layout.mic_selector,
                            st.devices.clone(),
                            st.config.input_device_id.clone(),
                            st.action_tx.clone(),
                        )
                    };
                    if let Some(choice) =
                        show_mic_popup_menu(hwnd, dpi, selector, &devices, selected.as_deref())
                        && let Ok(mut st) = rc.try_borrow_mut()
                    {
                        st.config.input_device_id = choice;
                        let _ = tx.send(SettingsAction::ConfigUpdated(st.config.clone()));
                        st.invalidate();
                    }
                }
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<SettingsState>;
                if let Some(rc) = ptr.as_ref() {
                    let mut st = rc.borrow_mut();
                    if !st.tracking_mouse {
                        request_mouse_leave(hwnd);
                        st.tracking_mouse = true;
                    }
                    let (x, y) = dip_coords(lparam, st.dpi);
                    let next = hit_test_layout(&st.layout, st.page, x, y);
                    if next != st.hovered {
                        st.hovered = next;
                        st.invalidate();
                    }
                }
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<SettingsState>;
                if let Some(rc) = ptr.as_ref() {
                    let mut st = rc.borrow_mut();
                    st.tracking_mouse = false;
                    if st.hovered.is_some() || st.pressed.is_some() {
                        st.hovered = None;
                        st.pressed = None;
                        st.invalidate();
                    }
                    // Safety: leaving the window while holding stops dictation.
                    if st.dictate_holding {
                        st.dictate_holding = false;
                        st.dictate_status = "Writing...".to_string();
                        let _ = st.action_tx.send(SettingsAction::DictateHold(false));
                        st.invalidate();
                    }
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<SettingsState>;
                if let Some(rc) = ptr.as_ref() {
                    let mut st = rc.borrow_mut();
                    let (x, y) = dip_coords(lparam, st.dpi);
                    st.pressed = hit_test_layout(&st.layout, st.page, x, y);
                    st.focused = st.pressed;
                    // Hold-to-Talk: mouse-down starts immediately (task §2).
                    if st.pressed == Some(ControlId::DictateBtn) && !st.dictate_holding {
                        st.dictate_holding = true;
                        st.dictate_status = "Listening...".to_string();
                        let _ = st.action_tx.send(SettingsAction::DictateHold(true));
                    }
                    st.invalidate();
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<SettingsState>;
                if let Some(rc) = ptr.as_ref() {
                    let mut st = rc.borrow_mut();
                    let (x, y) = dip_coords(lparam, st.dpi);
                    let released = hit_test_layout(&st.layout, st.page, x, y);
                    let pressed = st.pressed.take();
                    // Hold-to-Talk: any mouse-up ends the hold (task §2).
                    if st.dictate_holding {
                        st.dictate_holding = false;
                        st.dictate_status = "Writing...".to_string();
                        let _ = st.action_tx.send(SettingsAction::DictateHold(false));
                        st.invalidate();
                        return LRESULT(0);
                    }
                    if let (Some(p_id), Some(r_id)) = (pressed, released)
                        && p_id == r_id
                    {
                        activate_control(&mut st, r_id);
                    }
                    st.invalidate();
                }
                LRESULT(0)
            }
            WM_KEYDOWN => {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<SettingsState>;
                if let Some(rc) = ptr.as_ref() {
                    let mut st = rc.borrow_mut();
                    let vk = wparam.0 as u16;
                    if vk == VK_TAB.0 {
                        let shift = (GetKeyState(VK_SHIFT.0 as i32) & (0x8000u16 as i16)) != 0;
                        let order = st.focus_order();
                        let cur = st
                            .focused
                            .and_then(|f| order.iter().position(|x| std::mem::discriminant(x) == std::mem::discriminant(&f)));
                        let next_idx = match (cur, shift) {
                            (None, false) => 0,
                            (None, true) => order.len() - 1,
                            (Some(i), false) => (i + 1) % order.len(),
                            (Some(0), true) => order.len() - 1,
                            (Some(i), true) => i - 1,
                        };
                        st.focused = Some(order[next_idx]);
                        st.invalidate();
                        return LRESULT(0);
                    } else if vk == VK_SPACE.0 || vk == VK_RETURN.0 {
                        if let Some(fid) = st.focused {
                            activate_control(&mut st, fid);
                            return LRESULT(0);
                        }
                    } else if vk == VK_LEFT.0 || vk == VK_RIGHT.0 {
                        let delta: isize = if vk == VK_RIGHT.0 { 1 } else { -1 };
                        match st.focused {
                            Some(ControlId::ModeSeg(_)) => {
                                let cur = TriggerMode::all()
                                    .iter()
                                    .position(|&m| m == st.config.trigger_mode)
                                    .unwrap_or(0) as isize;
                                let next = (cur + delta).rem_euclid(3) as usize;
                                activate_control(&mut st, ControlId::ModeSeg(next));
                                return LRESULT(0);
                            }
                            Some(ControlId::LangSeg(_)) => {
                                let cur = LanguageMode::all()
                                    .iter()
                                    .position(|&l| l == st.config.language_mode)
                                    .unwrap_or(0) as isize;
                                let next = (cur + delta).rem_euclid(3) as usize;
                                activate_control(&mut st, ControlId::LangSeg(next));
                                return LRESULT(0);
                            }
                            _ => {}
                        }
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_TIMER if wparam.0 == TIMER_ANIM_ID => {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<SettingsState>;
                if let Some(rc) = ptr.as_ref() {
                    let mut st = rc.borrow_mut();
                    let targets = st.switch_targets();
                    for (cur, tgt) in st.switch_anim.iter_mut().zip(targets) {
                        *cur += (tgt - *cur) * 0.36;
                        if (*cur - tgt).abs() < 0.01 {
                            *cur = tgt;
                        }
                    }
                    if !st.mic_testing && st.mic_level_smooth > 0.0 {
                        st.mic_level_smooth = smooth_level(st.mic_level_smooth, 0.0);
                        if st.mic_level_smooth < 0.005 {
                            st.mic_level_smooth = 0.0;
                        }
                    }
                    st.sync_anim_timer();
                    st.invalidate();
                }
                LRESULT(0)
            }
            WM_DROPFILES => {
                let path = super::import::dropped_file(wparam);
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<SettingsState>;
                if let Some(state) = ptr.as_ref() {
                    let _ = state
                        .borrow()
                        .action_tx
                        .send(SettingsAction::DroppedAudio(path));
                }
                LRESULT(0)
            }
            WM_ACTIVATE if (wparam.0 & 0xFFFF) == WA_INACTIVE as usize => {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<SettingsState>;
                if let Some(state) = ptr.as_ref()
                    && let Ok(mut state) = state.try_borrow_mut()
                    && state.capturing_hotkey
                {
                    state.capturing_hotkey = false;
                    Win32KeyboardHook::set_capture_channel(None);
                    let _ = HOTKEY_CAPTURE_RX
                        .lock()
                        .map(|mut receiver| *receiver = None);
                    state.invalidate();
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_CLOSE => {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<SettingsState>;
                if !ptr.is_null() {
                    let st = (&*ptr).borrow();
                    let _ = st.action_tx.send(SettingsAction::MinimizedToTray);
                }
                LRESULT(0)
            }
            WM_NCDESTROY => {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<SettingsState>;
                if !ptr.is_null() {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    let rc = Rc::from_raw(ptr);
                    if rc.borrow().anim_timer_active {
                        let _ = KillTimer(Some(hwnd), TIMER_ANIM_ID);
                    }
                    drop(rc);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_and_settings_pages_fit_bounds_and_hit_tests_cleanly() {
        let l = compute_settings_layout(Page::Home);
        assert!(l.card_dictate.top >= l.page_title.bottom);
        assert!(l.card_dictation.bottom <= Page::Home.height());
        assert!(l.card_dictate.left >= RAIL_W);

        let hk_cx = (l.btn_hotkey.left + l.btn_hotkey.right) * 0.5;
        let hk_cy = (l.btn_hotkey.top + l.btn_hotkey.bottom) * 0.5;
        assert_eq!(
            hit_test_layout(&l, Page::Home, hk_cx, hk_cy),
            Some(ControlId::HotkeyBtn)
        );
        let mode_segs = segmented_rects(l.seg_mode, 3);
        assert_eq!(
            hit_test_layout(
                &l,
                Page::Home,
                (mode_segs[1].left + mode_segs[1].right) * 0.5,
                (mode_segs[1].top + mode_segs[1].bottom) * 0.5
            ),
            Some(ControlId::ModeSeg(1))
        );
        // Settings-only controls are not clickable on Home.
        assert_eq!(
            hit_test_layout(&l, Page::Home, l.btn_minimize.left + 10.0, l.btn_minimize.top + 10.0),
            None
        );

        let l = compute_settings_layout(Page::Settings);
        assert!(l.card_mic.top >= l.page_title.bottom);
        assert!(l.card_mic.bottom < l.card_system.top);
        assert!(l.card_system.bottom < l.btn_minimize.top);
        assert!(l.btn_minimize.bottom <= Page::Settings.height() - 10.0);
        let sw_row = l.switch_rows[2];
        assert_eq!(
            hit_test_layout(&l, Page::Settings, sw_row.left + 10.0, (sw_row.top + sw_row.bottom) * 0.5),
            Some(ControlId::SwitchAutostart)
        );
        // Home-only card heading is not clickable on Settings.
        assert_eq!(
            hit_test_layout(&l, Page::Settings, l.card_dictate.left + 20.0, l.card_dictate.top + 8.0),
            None
        );
        // Rail navigation is available on both pages.
        assert_eq!(
            hit_test_layout(&l, Page::Settings, l.rail_home.left + 10.0, l.rail_home.top + 10.0),
            Some(ControlId::NavHome)
        );
        assert_eq!(
            hit_test_layout(&l, Page::Home, l.rail_settings.left + 10.0, l.rail_settings.top + 10.0),
            Some(ControlId::NavSettings)
        );
        assert_eq!(hit_test_layout(&l, Page::Settings, 1.0, 1.0), None);
    }

    #[test]
    fn mic_menu_choice_maps_default_device_and_cancel() {
        let devices = vec![
            AudioInputDeviceInfo { id: "a".into(), name: "Mic A".into() },
            AudioInputDeviceInfo { id: "b".into(), name: "Mic B".into() },
        ];
        assert_eq!(mic_menu_choice(0, &devices), None);
        assert_eq!(mic_menu_choice(1, &devices), Some(None));
        assert_eq!(mic_menu_choice(2, &devices), Some(Some("a".into())));
        assert_eq!(mic_menu_choice(3, &devices), Some(Some("b".into())));
        assert_eq!(mic_menu_choice(4, &devices), None);
    }
}
