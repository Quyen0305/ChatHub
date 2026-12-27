#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <shlwapi.h>
#include <shlobj.h>
#include <wrl.h>
#include <WebView2.h>
#include <algorithm>
#include <string>

using Microsoft::WRL::Callback;
using Microsoft::WRL::ComPtr;
constexpr wchar_t home[] = L"https://halong.preview.invalid/";
constexpr wchar_t title[] = L"ChatHub  ·  Vịnh Hạ Long  —  Bản xem thử";
static ComPtr<ICoreWebView2Controller> controller;
static ComPtr<ICoreWebView2> browser;
static HWND window;

static HRESULT fail(HRESULT hr) {
    if (window) {
        wchar_t text[256];
        swprintf_s(text, L"Không thể mở bản xem thử. Hãy kiểm tra Microsoft Edge WebView2 Runtime.\nMã lỗi 0x%08X", static_cast<unsigned>(hr));
        MessageBoxW(window, text, title, MB_ICONERROR);
        PostMessageW(window, WM_CLOSE, 0, 0);
    }
    return hr;
}

static void resizeView() {
    RECT rect{};
    if (controller && GetClientRect(window, &rect)) controller->put_Bounds(rect);
}

static LRESULT CALLBACK message(HWND hwnd, UINT id, WPARAM wp, LPARAM lp) {
    switch(id) {
        case WM_GETMINMAXINFO: {
            auto info = reinterpret_cast<MINMAXINFO*>(lp);
            info->ptMinTrackSize = {420, 400};
            return 0;
        }
        case WM_SIZE:
            if (controller) {
                controller->put_IsVisible(wp != SIZE_MINIMIZED);
                if (wp != SIZE_MINIMIZED) resizeView();
            }
            return 0;
        case WM_DPICHANGED: {
            auto r = reinterpret_cast<RECT*>(lp);
            SetWindowPos(hwnd, nullptr, r->left, r->top, r->right-r->left, r->bottom-r->top, SWP_NOZORDER | SWP_NOACTIVATE);
            return 0;
        }
        case WM_SETFOCUS:
            if (controller) controller->MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
            return 0;
        case WM_DESTROY:
            window = nullptr;
            if (controller) controller->Close();
            browser.Reset();
            controller.Reset();
            PostQuitMessage(0);
            return 0;
    }
    return DefWindowProcW(hwnd,id,wp,lp);
}

// The preview document is served entirely from the EXE, with a stable origin for settings.
static HRESULT resource(ICoreWebView2Environment* env, ICoreWebView2WebResourceRequestedEventArgs* args) {
    ComPtr<ICoreWebView2WebResourceRequest> request;
    LPWSTR uri = nullptr;
    if (FAILED(args->get_Request(&request)) || FAILED(request->get_Uri(&uri))) return E_FAIL;
    bool page = uri && wcscmp(uri, home)==0;
    CoTaskMemFree(uri);
    ComPtr<IStream> content;
    if (page) {
        auto res = FindResourceW(nullptr, MAKEINTRESOURCEW(2), RT_RCDATA);
        auto data = res ? static_cast<const BYTE*>(LockResource(LoadResource(nullptr,res))) : nullptr;
        auto size = res ? SizeofResource(nullptr,res) : 0;
        if (!data || !size) return fail(E_FAIL);
        content.Attach(SHCreateMemStream(data,size));
        if(!content) return fail(E_OUTOFMEMORY);
    }
    ComPtr<ICoreWebView2WebResourceResponse> response;
    HRESULT hr=env->CreateWebResourceResponse(content.Get(), page?200:204, page?L"OK":L"No Content",
        L"Content-Type: text/html; charset=utf-8\r\nCache-Control: no-store", &response);
    if (FAILED(hr)) return fail(hr);
    return args->put_Response(response.Get());
}

static HRESULT created(ICoreWebView2Environment* env, HRESULT hr, ICoreWebView2Controller* view) {
    if (!window) return S_OK;
    if (FAILED(hr) || !view) return fail(FAILED(hr)?hr:E_FAIL);
    controller=view;
    if (FAILED(hr=view->get_CoreWebView2(&browser))) return fail(hr);
    ComPtr<ICoreWebView2Settings> settings;
    if (SUCCEEDED(browser->get_Settings(&settings))) {
        settings->put_AreDefaultContextMenusEnabled(FALSE);
        settings->put_IsStatusBarEnabled(FALSE);
    }
    EventRegistrationToken token{};
    if (FAILED(hr=browser->AddWebResourceRequestedFilter(L"*",COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL))) return fail(hr);
    auto environment=ComPtr<ICoreWebView2Environment>(env);
    hr=browser->add_WebResourceRequested(Callback<ICoreWebView2WebResourceRequestedEventHandler>(
        [environment](ICoreWebView2*,ICoreWebView2WebResourceRequestedEventArgs* args) {
            return resource(environment.Get(),args);
        }).Get(), &token);
    if (FAILED(hr)) return fail(hr);
    hr=browser->add_NavigationStarting(Callback<ICoreWebView2NavigationStartingEventHandler>(
        [](ICoreWebView2*,ICoreWebView2NavigationStartingEventArgs* args) {
            LPWSTR uri=nullptr;
            if(FAILED(args->get_Uri(&uri)) || !uri || wcscmp(uri,home)!=0) args->put_Cancel(TRUE);
            CoTaskMemFree(uri);
            return S_OK;
        }).Get(), &token);
    if (FAILED(hr)) return fail(hr);
    hr=browser->add_NewWindowRequested(Callback<ICoreWebView2NewWindowRequestedEventHandler>(
        [](ICoreWebView2*,ICoreWebView2NewWindowRequestedEventArgs* args){return args->put_Handled(TRUE);}).Get(), &token);
    if (FAILED(hr)) return fail(hr);
    resizeView();
    if (FAILED(hr=browser->Navigate(home))) return fail(hr);
    return S_OK;
}

static HRESULT start() {
    PWSTR local=nullptr;
    HRESULT hr=SHGetKnownFolderPath(FOLDERID_LocalAppData,0,nullptr,&local);
    if(FAILED(hr)) return hr;
    std::wstring profile=std::wstring(local)+L"\\ChatHub-HaLong-Preview\\WebView2";
    CoTaskMemFree(local);
    // Apply the media preference to this preview process alone.
    const wchar_t key[]=L"WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS";
    auto count=GetEnvironmentVariableW(key,nullptr,0);
    std::wstring args(count,L'\0');
    if(count) args.resize(GetEnvironmentVariableW(key,args.data(),count));
    args+=L" --autoplay-policy=no-user-gesture-required";
    if(!SetEnvironmentVariableW(key,args.c_str()))return HRESULT_FROM_WIN32(GetLastError());
    return CreateCoreWebView2EnvironmentWithOptions(nullptr,profile.c_str(),nullptr,
        Callback<ICoreWebView2CreateCoreWebView2EnvironmentCompletedHandler>(
        [](HRESULT result, ICoreWebView2Environment* env) -> HRESULT {
            if (!window) return S_OK;
            if (FAILED(result)||!env) return fail(FAILED(result)?result:E_FAIL);
            auto keep=ComPtr<ICoreWebView2Environment>(env);
            HRESULT h=env->CreateCoreWebView2Controller(window,
                Callback<ICoreWebView2CreateCoreWebView2ControllerCompletedHandler>(
                [keep](HRESULT result, ICoreWebView2Controller* ctl){return created(keep.Get(),result,ctl);}
                ).Get());
            return FAILED(h)?fail(h):S_OK;
        }).Get());
}

int WINAPI wWinMain(HINSTANCE app,HINSTANCE,PWSTR,int show) {
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    if (FAILED(CoInitializeEx(nullptr,COINIT_APARTMENTTHREADED))) return 1;
    WNDCLASSW wc{};
    wc.hInstance=app;
    wc.hCursor=LoadCursorW(nullptr,IDC_ARROW);
    wc.hIcon=LoadIconW(app,MAKEINTRESOURCEW(1));
    wc.hbrBackground=static_cast<HBRUSH>(GetStockObject(BLACK_BRUSH));
    wc.lpfnWndProc=message;
    wc.lpszClassName=L"HaLongPreview";
    RECT area{};
    SystemParametersInfoW(SPI_GETWORKAREA,0,&area,0);
    int width=std::min(1440L,area.right-area.left-32);
    int height=std::min(900L,area.bottom-area.top-32);
    if (RegisterClassW(&wc)) window=CreateWindowExW(0,wc.lpszClassName,title,WS_OVERLAPPEDWINDOW,
        (area.left+area.right-width)/2,(area.top+area.bottom-height)/2,width,height,nullptr,nullptr,app,nullptr);
    if(!window){CoUninitialize();return 1;}
    ShowWindow(window,show);
    auto hr=start();
    if(FAILED(hr))fail(hr);
    MSG msg{};
    while(GetMessageW(&msg,nullptr,0,0)>0){TranslateMessage(&msg);DispatchMessageW(&msg);}
    CoUninitialize();
    return FAILED(hr)?1:0;
}
