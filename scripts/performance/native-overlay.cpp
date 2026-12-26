// Offline Windows rendering experiment. No Tauri, settings, network or user data.
// g++ -std=c++17 -O2 native-overlay.cpp -o native-overlay.exe -ld2d1 -ldwrite -lgdi32 -luser32 -lpsapi
#define UNICODE
#define NOMINMAX
#include <windows.h>
#include <psapi.h>
#include <d2d1.h>
#include <dwrite.h>
#include <cstdio>
#include <cstdlib>
#include <cstdint>

static void check(bool ok, const char *operation) {
    if (!ok) {
        std::fprintf(stderr, "%s failed\n", operation);
        std::exit(1);
    }
}
static void pump(DWORD duration) {
    const auto until = GetTickCount64() + duration;
    MSG message;
    while (GetTickCount64() < until) {
        while (PeekMessageW(&message, nullptr, 0, 0, PM_REMOVE)) {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        const auto now = GetTickCount64();
        if (now < until)
            MsgWaitForMultipleObjects(0, nullptr, FALSE, static_cast<DWORD>(until - now), QS_ALLINPUT);
    }
}

int main() {
    constexpr int width = 452, height = 80;
    SetProcessDPIAware();
    POINT origin{-20000, -20000}, zero{};
    SIZE size{width, height};
    HWND window = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
        L"STATIC", L"Quota rendering probe", WS_POPUP, origin.x, origin.y, width, height,
        nullptr, nullptr, GetModuleHandleW(nullptr), nullptr);
    check(window != nullptr, "window");
    HDC dc = CreateCompatibleDC(nullptr);
    BITMAPINFO info{};
    info.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    info.bmiHeader.biWidth = width;
    info.bmiHeader.biHeight = -height;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    void *pixels = nullptr;
    HBITMAP bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &pixels, nullptr, 0);
    check(bitmap && pixels, "DIB");
    auto old = SelectObject(dc, bitmap);
    ID2D1Factory *factory = nullptr;
    ID2D1DCRenderTarget *target = nullptr;
    IDWriteFactory *text = nullptr;
    IDWriteTextFormat *large = nullptr, *small = nullptr;
    ID2D1SolidColorBrush *brush = nullptr;
    check(SUCCEEDED(D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, &factory)), "D2D");
    auto props = D2D1::RenderTargetProperties(D2D1_RENDER_TARGET_TYPE_SOFTWARE,
        D2D1::PixelFormat(DXGI_FORMAT_B8G8R8A8_UNORM, D2D1_ALPHA_MODE_PREMULTIPLIED), 96, 96);
    check(SUCCEEDED(factory->CreateDCRenderTarget(&props, &target)), "DC target");
    RECT bounds{0, 0, width, height};
    check(SUCCEEDED(target->BindDC(dc, &bounds)), "bind");
    check(SUCCEEDED(DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED, __uuidof(IDWriteFactory),
        reinterpret_cast<IUnknown**>(&text))), "DirectWrite");
    auto format = [&](float points, IDWriteTextFormat **result) {
        check(SUCCEEDED(text->CreateTextFormat(L"Segoe UI", nullptr, DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, points, L"en-US", result)), "font");
    };
    format(22, &large);
    format(14, &small);
    check(SUCCEEDED(target->CreateSolidColorBrush(D2D1::ColorF(0xffffff), &brush)), "brush");
    target->SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
    BLENDFUNCTION blend{AC_SRC_OVER, 0, 255, AC_SRC_ALPHA};
    auto draw = [&](bool changed) {
        target->BeginDraw();
        target->Clear(D2D1::ColorF(0u, 0.0f));
        brush->SetColor(D2D1::ColorF(0x162035, .94f));
        target->FillRoundedRectangle(D2D1::RoundedRect(D2D1::RectF(0, 0, width, height), 30, 30), brush);
        auto label = [&](int x, int y, const wchar_t *value, IDWriteTextFormat *font, unsigned color) {
            brush->SetColor(D2D1::ColorF(color));
            target->DrawText(value, static_cast<UINT32>(wcslen(value)), font,
                D2D1::RectF(float(x), float(y), float(x+112), float(height)), brush);
        };
        label(20, 23, L"Codex", large, 0xffffff);
        label(110, 10, changed ? L"5h  54%" : L"5h  69%", large, 0x8aeed7);
        label(110, 44, L"2h 18m", small, 0xc4d4ed);
        label(228, 10, L"7d  62%", large, 0x8aeed7);
        label(228, 44, L"3d 08h", small, 0xc4d4ed);
        label(350, 10, L"12.50", large, 0xffffff);
        label(350, 44, L"Credits", small, 0xc4d4ed);
        check(SUCCEEDED(target->EndDraw()), "draw");
        check(UpdateLayeredWindow(window, nullptr, &origin, &size, dc, &zero, 0, &blend, ULW_ALPHA), "present");
        const auto p = static_cast<const uint32_t*>(pixels);
        check(!p[0] && (p[40*width+220] >> 24) > 180, "alpha");
        uint32_t hash = 0;
        for (int i=0; i<width*height; ++i) hash = hash * 31 + p[i];
        return hash;
    };
    auto first = draw(false);
    ShowWindow(window, SW_SHOWNOACTIVATE);
    check(first != draw(true) && draw(false) == first, "reading change");
    pump(3350);
    for (int n=0; n<3; ++n) {
        pump(250);
        struct Counters {
            PROCESS_MEMORY_COUNTERS_EX base;
            SIZE_T private_ws;
            unsigned long long shared;
        } memory{};
        check(GetProcessMemoryInfo(GetCurrentProcess(), reinterpret_cast<PROCESS_MEMORY_COUNTERS*>(&memory),
            sizeof(memory)), "counters");
        check(memory.private_ws > 0, "private WS");
        std::printf("native %d %llu %llu\n", n, (unsigned long long)memory.base.PrivateUsage,
                    (unsigned long long)memory.private_ws);
    }
    brush->Release();
    large->Release();
    small->Release();
    text->Release();
    target->Release();
    factory->Release();
    SelectObject(dc, old);
    DeleteObject(bitmap);
    DeleteDC(dc);
    DestroyWindow(window);
}
