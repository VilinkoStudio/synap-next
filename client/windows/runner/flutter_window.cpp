#include "flutter_window.h"

#include <algorithm>
#include <dwmapi.h>
#include <flutter/standard_method_codec.h>
#include <flutter_windows.h>
#include <optional>
#include <windowsx.h>

#include "flutter/generated_plugin_registrant.h"

namespace {
enum Command { kBack = 101, kSidebar, kSearch };

HWND HeaderButton(HWND window, int id, const wchar_t *text) {
  HWND button = CreateWindowExW(
      0, L"BUTTON", text, WS_CHILD | WS_VISIBLE | BS_FLAT | WS_TABSTOP, 0, 0, 1,
      1, window, reinterpret_cast<HMENU>(static_cast<INT_PTR>(id)),
      GetModuleHandleW(nullptr), nullptr);
  SendMessageW(button, WM_SETFONT,
               reinterpret_cast<WPARAM>(GetStockObject(DEFAULT_GUI_FONT)),
               TRUE);
  return button;
}
} // namespace

FlutterWindow::FlutterWindow(const flutter::DartProject &project)
    : project_(project) {}

FlutterWindow::~FlutterWindow() {}

bool FlutterWindow::OnCreate() {
  if (!Win32Window::OnCreate()) {
    return false;
  }

  RECT frame = GetClientArea();

  // The size here must match the window dimensions to avoid unnecessary surface
  // creation / destruction in the startup path.
  flutter_controller_ = std::make_unique<flutter::FlutterViewController>(
      frame.right - frame.left, frame.bottom - frame.top, project_);
  // Ensure that basic setup of the controller was successful.
  if (!flutter_controller_->engine() || !flutter_controller_->view()) {
    return false;
  }
  RegisterPlugins(flutter_controller_->engine());
  SetChildContent(flutter_controller_->view()->GetNativeWindow());

  chrome_ = std::make_unique<flutter::MethodChannel<flutter::EncodableValue>>(
      flutter_controller_->engine()->messenger(), "synap/window",
      &flutter::StandardMethodCodec::GetInstance());
  chrome_->SetMethodCallHandler([this](const auto &call, auto result) {
    if (call.method_name() == "attach") {
      if (!integrated_) {
        MARGINS margins{0, 0, HeaderHeight(), 0};
        integrated_ =
            SUCCEEDED(DwmExtendFrameIntoClientArea(GetHandle(), &margins));
        if (integrated_) {
          back_ = HeaderButton(GetHandle(), kBack, L"\u8fd4\u56de");
          sidebar_ = HeaderButton(GetHandle(), kSidebar, L"\u4fa7\u680f");
          search_ =
              HeaderButton(GetHandle(), kSearch, L"\u641c\u7d22   Ctrl+K");
          SetWindowPos(GetHandle(), nullptr, 0, 0, 0, 0,
                       SWP_FRAMECHANGED | SWP_NOZORDER | SWP_NOMOVE |
                           SWP_NOSIZE);
          const RECT client = GetClientArea();
          MoveWindow(flutter_controller_->view()->GetNativeWindow(),
                     client.left, client.top, client.right - client.left,
                     client.bottom - client.top, TRUE);
          LayoutHeader();
        }
      }
      result->Success(flutter::EncodableValue(integrated_));
    } else if (call.method_name() == "update" && call.arguments()) {
      const auto &data = std::get<flutter::EncodableMap>(*call.arguments());
      EnableWindow(back_,
                   std::get<bool>(data.at(flutter::EncodableValue("back"))));
      const auto &title =
          std::get<std::string>(data.at(flutter::EncodableValue("title")));
      const int count =
          MultiByteToWideChar(CP_UTF8, 0, title.c_str(), -1, nullptr, 0);
      if (count > 0) {
        std::wstring wide(count, L'\0');
        MultiByteToWideChar(CP_UTF8, 0, title.c_str(), -1, wide.data(), count);
        SetWindowTextW(GetHandle(), wide.c_str());
      }
      result->Success();
    } else {
      result->NotImplemented();
    }
  });

  flutter_controller_->engine()->SetNextFrameCallback([&]() { this->Show(); });

  // Flutter can complete the first frame before the "show window" callback is
  // registered. The following call ensures a frame is pending to ensure the
  // window is shown. It is a no-op if the first frame hasn't completed yet.
  flutter_controller_->ForceRedraw();

  return true;
}

void FlutterWindow::OnDestroy() {
  chrome_.reset();
  if (flutter_controller_) {
    flutter_controller_ = nullptr;
  }

  Win32Window::OnDestroy();
}

LRESULT
FlutterWindow::MessageHandler(HWND hwnd, UINT const message,
                              WPARAM const wparam,
                              LPARAM const lparam) noexcept {
  if (integrated_) {
    LRESULT dwm_result = 0;
    if (DwmDefWindowProc(hwnd, message, wparam, lparam, &dwm_result))
      return dwm_result;
    if (message == WM_NCCALCSIZE && wparam) {
      // Keep the system's left, right and bottom resize borders.
      auto *params = reinterpret_cast<NCCALCSIZE_PARAMS *>(lparam);
      const LONG top = params->rgrc[0].top;
      DefWindowProcW(hwnd, message, wparam, lparam);
      params->rgrc[0].top =
          top + (IsZoomed(hwnd) ? GetSystemMetrics(SM_CYFRAME) +
                                      GetSystemMetrics(SM_CXPADDEDBORDER)
                                : 0);
      return 0;
    }
    if (message == WM_NCHITTEST) {
      POINT pt{GET_X_LPARAM(lparam), GET_Y_LPARAM(lparam)};
      ScreenToClient(hwnd, &pt);
      const auto hit = DefWindowProcW(hwnd, message, wparam, lparam);
      if (hit != HTCLIENT)
        return hit;
      if (!IsZoomed(hwnd) && pt.y >= 0 && pt.y < GetSystemMetrics(SM_CYFRAME))
        return HTTOP;
      if (pt.y >= 0 && pt.y < HeaderHeight())
        return HTCAPTION;
    }
    if (message == WM_SIZE)
      LayoutHeader();
    if (message == WM_COMMAND && HIWORD(wparam) == BN_CLICKED) {
      const char *action = nullptr;
      switch (LOWORD(wparam)) {
      case kSidebar:
        action = "sidebar";
        break;
      case kBack:
        action = "back";
        break;
      case kSearch:
        action = "search";
        break;
      }
      if (action) {
        SetFocus(flutter_controller_->view()->GetNativeWindow());
        chrome_->InvokeMethod(action, nullptr);
        return 0;
      }
    }
  }
  // Give Flutter, including plugins, an opportunity to handle window messages.
  if (flutter_controller_) {
    std::optional<LRESULT> result =
        flutter_controller_->HandleTopLevelWindowProc(hwnd, message, wparam,
                                                      lparam);
    if (result) {
      return *result;
    }
  }

  switch (message) {
  case WM_FONTCHANGE:
    flutter_controller_->engine()->ReloadSystemFonts();
    break;
  }

  return Win32Window::MessageHandler(hwnd, message, wparam, lparam);
}

int FlutterWindow::HeaderHeight() {
  return MulDiv(44, FlutterDesktopGetDpiForHWND(GetHandle()), 96);
}

RECT FlutterWindow::GetClientArea() {
  RECT rect = Win32Window::GetClientArea();
  if (integrated_)
    rect.top = std::min<LONG>(rect.bottom, HeaderHeight());
  return rect;
}

void FlutterWindow::LayoutHeader() {
  RECT frame = Win32Window::GetClientArea();
  const int dpi = FlutterDesktopGetDpiForHWND(GetHandle());
  auto px = [dpi](int value) { return MulDiv(value, dpi, 96); };
  const int right = static_cast<int>(frame.right) - px(145);
  const int left = px(96);
  const int width = std::min(px(280), std::max(0, right - left));
  MoveWindow(back_, px(4), px(6), px(42), px(32), TRUE);
  MoveWindow(sidebar_, px(48), px(6), px(44), px(32), TRUE);
  ShowWindow(search_, width >= px(55) ? SW_SHOWNA : SW_HIDE);
  MoveWindow(search_,
             std::clamp((static_cast<int>(frame.right) - width) / 2, left,
                        std::max(left, right - width)),
             px(6), width, px(32), TRUE);
}
