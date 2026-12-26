#[cfg(windows)]
mod win_impl {
    use base64::Engine as _;
    use image::{ImageBuffer, Rgba};
    use std::cell::RefCell;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
        CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, GetDC, GetDIBits,
        InvalidateRect, LineTo, MoveToEx, Rectangle, ReleaseDC, RoundRect, SelectObject,
        SetBkMode, SetTextColor, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, DT_CENTER,
        DT_SINGLELINE, DT_VCENTER, HBITMAP, HDC, PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
    };
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, OpenClipboard,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Memory::{GlobalLock, GlobalUnlock};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        RegisterHotKey, ReleaseCapture, SetCapture, UnregisterHotKey, MOD_CONTROL, MOD_SHIFT,
        VK_ESCAPE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetForegroundWindow,
        GetMessageW, GetSystemMetrics, GetWindowTextW, LoadCursorW, PostQuitMessage,
        RegisterClassW, SetTimer, ShowWindow, TranslateMessage, IDC_ARROW, IDC_CROSS, MSG,
        SM_CXSCREEN, SM_CYSCREEN, SW_SHOW, SW_SHOWNOACTIVATE, WM_CREATE, WM_DESTROY,
        WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONUP,
        WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
        WS_VISIBLE,
    };

    const CF_UNICODETEXT: u32 = 13;
    const HOTKEY_LASSO: i32 = 1;
    const HOTKEY_BOX: i32 = 2;
    const TIMER_TRACK_WINDOW: usize = 101;

    const BAR_W: i32 = 268;
    const BAR_H: i32 = 42;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum CaptureMode {
        Box,
        Lasso,
    }

    struct CaptureSession {
        mode: CaptureMode,
        screen_w: i32,
        screen_h: i32,
        rgba: Vec<u8>,
        bitmap: HBITMAP,
        dragging: bool,
        points: Vec<(i32, i32)>,
        window_title: String,
    }

    struct OverlayGlobals {
        server_url: String,
        toolbar_hwnd: HWND,
        capture_hwnd: HWND,
        last_target_title: String,
        status_text: String,
        capture: Option<CaptureSession>,
    }

    thread_local! {
        static STATE: RefCell<OverlayGlobals> = RefCell::new(OverlayGlobals {
            server_url: "http://127.0.0.1:7458".to_string(),
            toolbar_hwnd: std::ptr::null_mut(),
            capture_hwnd: std::ptr::null_mut(),
            last_target_title: "Desktop Window".to_string(),
            status_text: "Ready".to_string(),
            capture: None,
        });
    }

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
        (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
    }

    fn read_window_title(hwnd: HWND) -> String {
        if hwnd.is_null() {
            return String::new();
        }
        let mut buf = [0u16; 512];
        let len = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        if len <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..len as usize])
            .trim()
            .to_string()
    }

    fn read_clipboard_text() -> Option<String> {
        unsafe {
            if OpenClipboard(std::ptr::null_mut()) == 0 {
                return None;
            }
            let handle = GetClipboardData(CF_UNICODETEXT);
            let result = if !handle.is_null() {
                let ptr = GlobalLock(handle) as *const u16;
                if !ptr.is_null() {
                    let mut len = 0usize;
                    while *ptr.add(len) != 0 && len < 65536 {
                        len += 1;
                    }
                    let slice = std::slice::from_raw_parts(ptr, len);
                    let txt = String::from_utf16_lossy(slice);
                    GlobalUnlock(handle);
                    Some(txt)
                } else {
                    None
                }
            } else {
                None
            };
            CloseClipboard();
            result
        }
    }

    fn capture_full_screen() -> Option<(i32, i32, Vec<u8>, HBITMAP)> {
        unsafe {
            let w = GetSystemMetrics(SM_CXSCREEN);
            let h = GetSystemMetrics(SM_CYSCREEN);
            if w <= 0 || h <= 0 {
                return None;
            }
            let screen_dc = GetDC(std::ptr::null_mut());
            let mem_dc = CreateCompatibleDC(screen_dc);
            let bmp = CreateCompatibleBitmap(screen_dc, w, h);
            let old = SelectObject(mem_dc, bmp);
            BitBlt(mem_dc, 0, 0, w, h, screen_dc, 0, 0, SRCCOPY);
            SelectObject(mem_dc, old);

            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    biSizeImage: 0,
                    biXPelsPerMeter: 0,
                    biYPelsPerMeter: 0,
                    biClrUsed: 0,
                    biClrImportant: 0,
                },
                bmiColors: [std::mem::zeroed(); 1],
            };

            let mut bgra = vec![0u8; (w * h * 4) as usize];
            GetDIBits(
                mem_dc,
                bmp,
                0,
                h as u32,
                bgra.as_mut_ptr() as *mut _,
                &mut bmi,
                DIB_RGB_COLORS,
            );
            DeleteDC(mem_dc);
            ReleaseDC(std::ptr::null_mut(), screen_dc);

            // Convert BGRA -> RGBA
            let mut rgba = vec![255u8; bgra.len()];
            for i in (0..bgra.len()).step_by(4) {
                rgba[i] = bgra[i + 2];
                rgba[i + 1] = bgra[i + 1];
                rgba[i + 2] = bgra[i];
                rgba[i + 3] = 255;
            }
            Some((w, h, rgba, bmp))
        }
    }

    fn post_clip_async(server_url: String, payload: serde_json::Value) {
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            if let Ok(rt) = rt {
                let _ = rt.block_on(async move {
                    let client = reqwest::Client::new();
                    let _ = client
                        .post(format!("{server_url}/api/clips"))
                        .json(&payload)
                        .send()
                        .await;
                });
            }
        });
    }

    fn begin_capture(mode: CaptureMode) {
        let Some((w, h, rgba, bitmap)) = capture_full_screen() else {
            return;
        };

        let target_title = STATE.with(|s| {
            let mut st = s.borrow_mut();
            let title = st.last_target_title.clone();
            if let Some(prev) = st.capture.take() {
                unsafe {
                    DeleteObject(prev.bitmap);
                }
            }
            st.capture = Some(CaptureSession {
                mode,
                screen_w: w,
                screen_h: h,
                rgba,
                bitmap,
                dragging: false,
                points: Vec::new(),
                window_title: title.clone(),
            });
            title
        });

        let class_name = wide("ShoelaceCaptureOverlay");
        let title_w = wide(&format!("Shoelace Snip ({target_title})"));
        unsafe {
            let hinst = GetModuleHandleW(std::ptr::null());
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                class_name.as_ptr(),
                title_w.as_ptr(),
                WS_POPUP | WS_VISIBLE,
                0,
                0,
                w,
                h,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinst,
                std::ptr::null(),
            );
            STATE.with(|s| s.borrow_mut().capture_hwnd = hwnd);
            ShowWindow(hwnd, SW_SHOW);
        }
    }

    fn finish_capture(commit: bool) {
        let (hwnd, server_url, session_opt) = STATE.with(|s| {
            let mut st = s.borrow_mut();
            let hwnd = st.capture_hwnd;
            st.capture_hwnd = std::ptr::null_mut();
            (hwnd, st.server_url.clone(), st.capture.take())
        });

        if !hwnd.is_null() {
            unsafe {
                ReleaseCapture();
                DestroyWindow(hwnd);
            }
        }

        if let Some(session) = session_opt {
            unsafe {
                DeleteObject(session.bitmap);
            }
            if commit && session.points.len() >= 2 {
                let mut min_x = i32::MAX;
                let mut min_y = i32::MAX;
                let mut max_x = i32::MIN;
                let mut max_y = i32::MIN;
                for &(x, y) in &session.points {
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
                let x0 = min_x.clamp(0, session.screen_w - 1) as u32;
                let y0 = min_y.clamp(0, session.screen_h - 1) as u32;
                let x1 = max_x.clamp(0, session.screen_w - 1) as u32;
                let y1 = max_y.clamp(0, session.screen_h - 1) as u32;
                let cw = x1.saturating_sub(x0);
                let ch = y1.saturating_sub(y0);

                if cw >= 12 && ch >= 12 {
                    if let Some(full_img) = ImageBuffer::<Rgba<u8>, _>::from_raw(
                        session.screen_w as u32,
                        session.screen_h as u32,
                        session.rgba,
                    ) {
                        let cropped = image::imageops::crop_imm(&full_img, x0, y0, cw, ch).to_image();
                        let mut png_bytes = Vec::new();
                        let mut cursor = std::io::Cursor::new(&mut png_bytes);
                        if cropped.write_to(&mut cursor, image::ImageFormat::Png).is_ok() {
                            let b64 = base64::engine::general_purpose::STANDARD.encode(&png_bytes);
                            let mode_str = match session.mode {
                                CaptureMode::Box => "box",
                                CaptureMode::Lasso => "lasso",
                            };
                            let clipboard_hint = read_clipboard_text()
                                .map(|s| s.trim().to_string())
                                .filter(|s| !s.is_empty() && s.len() < 4000);
                            let payload = serde_json::json!({
                                "mode": mode_str,
                                "window_title": session.window_title,
                                "raw_text": clipboard_hint,
                                "image_base64": b64,
                                "cropped_hint": true,
                            });
                            post_clip_async(server_url, payload);
                            STATE.with(|s| {
                                let mut st = s.borrow_mut();
                                st.status_text = format!("Sent {mode_str}!");
                                if !st.toolbar_hwnd.is_null() {
                                    unsafe { InvalidateRect(st.toolbar_hwnd, std::ptr::null(), 1); }
                                }
                            });
                        }
                    }
                }
            }
        }
    }

    fn draw_button(hdc: HDC, rect: RECT, fill: COLORREF, text_color: COLORREF, label: &str) {
        unsafe {
            let brush = CreateSolidBrush(fill);
            let pen = CreatePen(PS_SOLID as i32, 1, rgb(51, 65, 85));
            let old_b = SelectObject(hdc, brush);
            let old_p = SelectObject(hdc, pen);
            RoundRect(hdc, rect.left, rect.top, rect.right, rect.bottom, 10, 10);
            SelectObject(hdc, old_b);
            SelectObject(hdc, old_p);
            DeleteObject(brush);
            DeleteObject(pen);

            SetBkMode(hdc, TRANSPARENT as i32);
            SetTextColor(hdc, text_color);
            let mut r = rect;
            let w = wide(label);
            DrawTextW(
                hdc,
                w.as_ptr(),
                -1,
                &mut r,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
        }
    }

    unsafe extern "system" fn toolbar_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_CREATE => {
                unsafe {
                    SetTimer(hwnd, TIMER_TRACK_WINDOW, 400, None);
                    RegisterHotKey(hwnd, HOTKEY_LASSO, MOD_CONTROL | MOD_SHIFT, b'L' as u32);
                    RegisterHotKey(hwnd, HOTKEY_BOX, MOD_CONTROL | MOD_SHIFT, b'B' as u32);
                }
                0
            }
            WM_TIMER => {
                if wparam == TIMER_TRACK_WINDOW {
                    let fg = unsafe { GetForegroundWindow() };
                    STATE.with(|s| {
                        let mut st = s.borrow_mut();
                        if !fg.is_null() && fg != st.toolbar_hwnd && fg != st.capture_hwnd {
                            let title = read_window_title(fg);
                            if !title.is_empty() && !title.starts_with("Shoelace") {
                                st.last_target_title = title;
                            }
                        }
                    });
                }
                0
            }
            WM_HOTKEY => {
                match wparam as i32 {
                    HOTKEY_LASSO => begin_capture(CaptureMode::Lasso),
                    HOTKEY_BOX => begin_capture(CaptureMode::Box),
                    _ => {}
                }
                0
            }
            WM_PAINT => {
                unsafe {
                    let mut ps: PAINTSTRUCT = std::mem::zeroed();
                    let hdc = BeginPaint(hwnd, &mut ps);
                    let bg = CreateSolidBrush(rgb(14, 16, 20));
                    let full = RECT {
                        left: 0,
                        top: 0,
                        right: BAR_W,
                        bottom: BAR_H,
                    };
                    FillRect(hdc, &full, bg);
                    DeleteObject(bg);

                    let font = CreateFontW(
                        15,
                        0,
                        0,
                        0,
                        600,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                        wide("Segoe UI").as_ptr(),
                    );
                    let old_f = SelectObject(hdc, font);

                    // [Lasso] [Box] [Text] [Live] [X]
                    draw_button(
                        hdc,
                        RECT { left: 6, top: 6, right: 64, bottom: 36 },
                        rgb(249, 115, 22),
                        rgb(14, 16, 20),
                        "Lasso",
                    );
                    draw_button(
                        hdc,
                        RECT { left: 68, top: 6, right: 118, bottom: 36 },
                        rgb(30, 41, 59),
                        rgb(248, 250, 252),
                        "Box",
                    );
                    draw_button(
                        hdc,
                        RECT { left: 122, top: 6, right: 174, bottom: 36 },
                        rgb(30, 41, 59),
                        rgb(248, 250, 252),
                        "Text",
                    );
                    draw_button(
                        hdc,
                        RECT { left: 178, top: 6, right: 230, bottom: 36 },
                        rgb(16, 185, 129),
                        rgb(14, 16, 20),
                        "Live",
                    );
                    draw_button(
                        hdc,
                        RECT { left: 234, top: 6, right: 262, bottom: 36 },
                        rgb(51, 65, 85),
                        rgb(248, 250, 252),
                        "X",
                    );

                    SelectObject(hdc, old_f);
                    DeleteObject(font);
                    EndPaint(hwnd, &ps);
                }
                0
            }
            WM_LBUTTONDOWN => {
                let x = (lparam & 0xFFFF) as i16 as i32;
                if (6..=64).contains(&x) {
                    begin_capture(CaptureMode::Lasso);
                } else if (68..=118).contains(&x) {
                    begin_capture(CaptureMode::Box);
                } else if (122..=174).contains(&x) {
                    let (server_url, target) = STATE.with(|s| {
                        let st = s.borrow();
                        (st.server_url.clone(), st.last_target_title.clone())
                    });
                    if let Some(clip_txt) = read_clipboard_text() {
                        if !clip_txt.trim().is_empty() {
                            post_clip_async(
                                server_url,
                                serde_json::json!({
                                    "mode": "text",
                                    "window_title": target,
                                    "raw_text": clip_txt,
                                    "cropped_hint": true,
                                }),
                            );
                        }
                    }
                } else if (178..=230).contains(&x) {
                    let url = STATE.with(|s| format!("{}/live", s.borrow().server_url));
                    let _ = std::process::Command::new("cmd")
                        .args(["/C", "start", "", &url])
                        .spawn();
                } else if (234..=262).contains(&x) {
                    unsafe {
                        DestroyWindow(hwnd);
                    }
                }
                0
            }
            WM_DESTROY => {
                unsafe {
                    UnregisterHotKey(hwnd, HOTKEY_LASSO);
                    UnregisterHotKey(hwnd, HOTKEY_BOX);
                    PostQuitMessage(0);
                }
                0
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    unsafe extern "system" fn capture_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_KEYDOWN => {
                if wparam as u16 == VK_ESCAPE {
                    finish_capture(false);
                }
                0
            }
            WM_RBUTTONUP => {
                finish_capture(false);
                0
            }
            WM_LBUTTONDOWN => {
                let x = (lparam & 0xFFFF) as i16 as i32;
                let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                STATE.with(|s| {
                    if let Some(cap) = s.borrow_mut().capture.as_mut() {
                        cap.dragging = true;
                        cap.points.clear();
                        cap.points.push((x, y));
                    }
                });
                unsafe {
                    SetCapture(hwnd);
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                }
                0
            }
            WM_MOUSEMOVE => {
                let x = (lparam & 0xFFFF) as i16 as i32;
                let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                let redraw = STATE.with(|s| {
                    let mut st = s.borrow_mut();
                    if let Some(cap) = st.capture.as_mut() {
                        if cap.dragging {
                            match cap.mode {
                                CaptureMode::Box => {
                                    if cap.points.len() == 1 {
                                        cap.points.push((x, y));
                                    } else if cap.points.len() >= 2 {
                                        cap.points[1] = (x, y);
                                    }
                                }
                                CaptureMode::Lasso => {
                                    cap.points.push((x, y));
                                }
                            }
                            return true;
                        }
                    }
                    false
                });
                if redraw {
                    unsafe {
                        InvalidateRect(hwnd, std::ptr::null(), 0);
                    }
                }
                0
            }
            WM_LBUTTONUP => {
                finish_capture(true);
                0
            }
            WM_PAINT => {
                unsafe {
                    let mut ps: PAINTSTRUCT = std::mem::zeroed();
                    let hdc = BeginPaint(hwnd, &mut ps);
                    STATE.with(|s| {
                        let st = s.borrow();
                        if let Some(cap) = st.capture.as_ref() {
                            let mem_dc = CreateCompatibleDC(hdc);
                            let old_bmp = SelectObject(mem_dc, cap.bitmap);
                            BitBlt(
                                hdc,
                                0,
                                0,
                                cap.screen_w,
                                cap.screen_h,
                                mem_dc,
                                0,
                                0,
                                SRCCOPY,
                            );
                            SelectObject(mem_dc, old_bmp);
                            DeleteDC(mem_dc);

                            // Top instruction banner
                            let banner = RECT {
                                left: (cap.screen_w - 520) / 2,
                                top: 18,
                                right: (cap.screen_w + 520) / 2,
                                bottom: 52,
                            };
                            let mode_label = match cap.mode {
                                CaptureMode::Box => "BOX SELECT",
                                CaptureMode::Lasso => "FREEHAND LASSO",
                            };
                            draw_button(
                                hdc,
                                banner,
                                rgb(14, 16, 20),
                                rgb(249, 115, 22),
                                &format!("Shoelace {mode_label} · Drag to clip · Right-click or Esc to cancel"),
                            );

                            // Draw selection outline in warm Hack-the-Flame orange
                            if cap.points.len() >= 2 {
                                let pen = CreatePen(PS_SOLID as i32, 3, rgb(249, 115, 22));
                                let old_p = SelectObject(hdc, pen);
                                let null_brush = windows_sys::Win32::Graphics::Gdi::GetStockObject(
                                    windows_sys::Win32::Graphics::Gdi::NULL_BRUSH as i32,
                                );
                                let old_b = SelectObject(hdc, null_brush);

                                match cap.mode {
                                    CaptureMode::Box => {
                                        let (x0, y0) = cap.points[0];
                                        let (x1, y1) = cap.points[1];
                                        Rectangle(
                                            hdc,
                                            x0.min(x1),
                                            y0.min(y1),
                                            x0.max(x1),
                                            y0.max(y1),
                                        );
                                    }
                                    CaptureMode::Lasso => {
                                        let mut pt = POINT { x: 0, y: 0 };
                                        let (sx, sy) = cap.points[0];
                                        MoveToEx(hdc, sx, sy, &mut pt);
                                        for &(px, py) in &cap.points[1..] {
                                            LineTo(hdc, px, py);
                                        }
                                        LineTo(hdc, sx, sy);
                                    }
                                }
                                SelectObject(hdc, old_b);
                                SelectObject(hdc, old_p);
                                DeleteObject(pen);
                            }
                        }
                    });
                    EndPaint(hwnd, &ps);
                }
                0
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    pub fn run_overlay(server_url: &str) {
        STATE.with(|s| {
            s.borrow_mut().server_url = server_url.to_string();
        });

        unsafe {
            let hinst = GetModuleHandleW(std::ptr::null());
            let bar_class = wide("ShoelaceFloatingBar");
            let cap_class = wide("ShoelaceCaptureOverlay");

            let wc_bar = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(toolbar_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: std::ptr::null_mut(),
                hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: bar_class.as_ptr(),
            };
            RegisterClassW(&wc_bar);

            let wc_cap = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(capture_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: std::ptr::null_mut(),
                hCursor: LoadCursorW(std::ptr::null_mut(), IDC_CROSS),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: cap_class.as_ptr(),
            };
            RegisterClassW(&wc_cap);

            let screen_w = GetSystemMetrics(SM_CXSCREEN);
            let x = (screen_w - BAR_W - 22).max(12);
            let y = 18;

            let title = wide("Shoelace Overlay");
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                bar_class.as_ptr(),
                title.as_ptr(),
                WS_POPUP | WS_VISIBLE,
                x,
                y,
                BAR_W,
                BAR_H,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinst,
                std::ptr::null(),
            );
            STATE.with(|s| s.borrow_mut().toolbar_hwnd = hwnd);
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);

            println!("Shoelace desktop overlay active in top-right corner (Ctrl+Shift+L = Lasso, Ctrl+Shift+B = Box)");

            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

#[cfg(windows)]
pub fn run_overlay(server_url: &str) {
    win_impl::run_overlay(server_url);
}

#[cfg(not(windows))]
pub fn run_overlay(server_url: &str) {
    eprintln!("Native desktop overlay is Windows-only. Open {server_url}/live in your browser to use the interactive clipper.");
}
