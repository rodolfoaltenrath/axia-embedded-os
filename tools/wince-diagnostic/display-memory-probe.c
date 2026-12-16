/* Windows CE display and virtual-memory inquiry. No physical mapping. */
#define _WIN32_WCE 0x0600
#include <windows.h>

static WCHAR text[256], path[64];
static HANDLE report;
static BOOL failed;
static DEVMODEW mode;
static DISPLAY_DEVICEW device;
typedef BOOL (WINAPI *EnumModeFn)(LPCWSTR, DWORD, DEVMODEW *);
typedef BOOL (WINAPI *EnumDeviceFn)(LPCWSTR, DWORD, DISPLAY_DEVICEW *, DWORD);
typedef HBITMAP (WINAPI *CreateDibFn)(HDC, const BITMAPINFO *, UINT, void **, HANDLE, DWORD);
typedef BOOL (WINAPI *DeleteObjectFn)(HGDIOBJ);
static struct { BITMAPINFOHEADER header; DWORD masks[3]; } dib_info;

static void record(const WCHAR *s) {
    DWORD n, bytes = lstrlenW(s) * sizeof(WCHAR);
    if (!failed && (!WriteFile(report, s, bytes, &n, NULL) || n != bytes || !FlushFileBuffers(report))) failed = TRUE;
}

void WinMainCRTStartup(void) {
    DWORD i, n, err, got;
    WORD bom = 0xfeff;
    BOOL ok;
    HMODULE gx;
    HMODULE core;
    EnumModeFn enum_mode;
    EnumDeviceFn enum_device;
    CreateDibFn create_dib;
    DeleteObjectFn delete_object;
    HBITMAP bitmap;
    void *bits;
    LPVOID memory;
    MEMORY_BASIC_INFORMATION info;
    static const WCHAR *names[] = {
        L"?GXOpenDisplay@@YAHPAUHWND__@@K@Z", L"?GXCloseDisplay@@YAHXZ",
        L"?GXBeginDraw@@YAPAXXZ", L"?GXEndDraw@@YAHXZ",
        L"?GXGetDisplayProperties@@YA?AUGXDisplayProperties@@XZ",
        L"GXOpenDisplay", L"GXCloseDisplay", L"GXBeginDraw", L"GXEndDraw", L"GXGetDisplayProperties"
    };
    report = INVALID_HANDLE_VALUE;
    for (i = 0; i < 1000; ++i) {
        wsprintfW(path, L"\\ResidentFlash\\AXDP%03u.TXT", i);
        report = CreateFileW(path, GENERIC_WRITE, FILE_SHARE_READ, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
        if (report != INVALID_HANDLE_VALUE || GetLastError() != ERROR_FILE_EXISTS) break;
    }
    if (report == INVALID_HANDLE_VALUE) {
        MessageBoxW(NULL, L"Nao foi possivel criar AXDPxxx.TXT", L"Axia diagnostico", MB_OK);
        ExitProcess(1);
    }
    if (!WriteFile(report, &bom, sizeof(bom), &n, NULL) || n != sizeof(bom)) failed = TRUE;
    record(L"Axia: sondagem de display e memoria virtual v1\r\n[Modo GDI]\r\nConsultando...\r\n");
    core = GetModuleHandleW(L"coredll.dll");
    enum_mode = core ? (EnumModeFn)GetProcAddressW(core, L"EnumDisplaySettings") : NULL;
    enum_device = core ? (EnumDeviceFn)GetProcAddressW(core, L"EnumDisplayDevices") : NULL;
    wsprintfW(text, L"APIs: modo %u; dispositivo %u\r\n", enum_mode != NULL, enum_device != NULL); record(text);
    mode.dmSize = sizeof(mode);
    SetLastError(0);
    ok = enum_mode ? enum_mode(NULL, ENUM_CURRENT_SETTINGS, &mode) : FALSE;
    err = GetLastError();
    wsprintfW(text, L"EnumDisplaySettings: %u; erro %lu; largura %lu; altura %lu; bits %lu; campos 0x%08lX\r\n", ok, err, mode.dmPelsWidth, mode.dmPelsHeight, mode.dmBitsPerPel, mode.dmFields);
    record(text);
    device.cb = sizeof(device);
    SetLastError(0);
    ok = enum_device ? enum_device(NULL, 0, &device, 0) : FALSE;
    err = GetLastError();
    device.DeviceName[31] = 0;
    device.DeviceString[127] = 0;
    wsprintfW(text, L"EnumDisplayDevices: %u; erro %lu\r\n", ok, err);
    record(text);
    if (ok) {
        record(L"Nome: "); record(device.DeviceName); record(L"\r\n");
        record(L"Descricao: "); record(device.DeviceString); record(L"\r\n");
    }
    record(L"[GAPI: apenas carga e busca de simbolos; sem abrir display]\r\nCarregando gx.dll...\r\n");
    SetLastError(0);
    gx = LoadLibraryW(L"\\Windows\\gx.dll");
    err = GetLastError();
    wsprintfW(text, L"LoadLibrary gx.dll: %u; erro %lu\r\n", gx != NULL, err); record(text);
    if (gx) {
        for (i = 0; i < sizeof(names) / sizeof(names[0]); ++i) {
            wsprintfW(text, L"Simbolo %lu: %u\r\n", i, GetProcAddressW(gx, names[i]) != NULL); record(text);
        }
        ok = FreeLibrary(gx);
        wsprintfW(text, L"FreeLibrary: %u\r\n", ok); record(text);
    }
    record(L"[Bitmap RGB565 em memoria propria; nao e framebuffer fisico]\r\n");
    create_dib = core ? (CreateDibFn)GetProcAddressW(core, L"CreateDIBSection") : NULL;
    delete_object = core ? (DeleteObjectFn)GetProcAddressW(core, L"DeleteObject") : NULL;
    wsprintfW(text, L"APIs: CreateDIBSection %u; DeleteObject %u\r\n", create_dib != NULL, delete_object != NULL); record(text);
    if (create_dib && delete_object) {
        dib_info.header.biSize = sizeof(BITMAPINFOHEADER);
        dib_info.header.biWidth = 480;
        dib_info.header.biHeight = 272;
        dib_info.header.biPlanes = 1;
        dib_info.header.biBitCount = 16;
        dib_info.header.biCompression = BI_BITFIELDS;
        dib_info.masks[0] = 0xf800;
        dib_info.masks[1] = 0x07e0;
        dib_info.masks[2] = 0x001f;
        bits = NULL;
        SetLastError(0);
        bitmap = create_dib(NULL, (const BITMAPINFO *)&dib_info, DIB_RGB_COLORS, &bits, NULL, 0);
        err = GetLastError();
        wsprintfW(text, L"CreateDIBSection: %u; ponteiro %u; erro %lu\r\n", bitmap != NULL, bits != NULL, err); record(text);
        if (bitmap && bits) {
            volatile WORD *pixel = (volatile WORD *)bits;
            pixel[0] = 0xf800; pixel[1] = 0x07e0; pixel[2] = 0x001f;
            wsprintfW(text, L"Leitura dos tres pixels: %04X %04X %04X\r\n", pixel[0], pixel[1], pixel[2]); record(text);
        }
        if (bitmap) {
            SetLastError(0); ok = delete_object(bitmap); err = GetLastError();
            wsprintfW(text, L"DeleteObject: %u; erro %lu\r\n", ok, err); record(text);
        }
    }
    record(L"[Memoria virtual: reserva propria de 4096 bytes]\r\n");
    SetLastError(0);
    memory = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    err = GetLastError();
    wsprintfW(text, L"VirtualAlloc: %u; erro %lu\r\n", memory != NULL, err); record(text);
    if (memory) {
        SetLastError(0);
        got = VirtualQuery(memory, &info, sizeof(info));
        err = GetLastError();
        wsprintfW(text, L"VirtualQuery: bytes %lu; erro %lu; estrutura %u\r\n", got, err, sizeof(info)); record(text);
        if (got == sizeof(info)) {
            wsprintfW(text, L"Regiao: tamanho %lu; estado 0x%08lX; protecao 0x%08lX; tipo 0x%08lX\r\n", info.RegionSize, info.State, info.Protect, info.Type); record(text);
        }
        SetLastError(0);
        ok = VirtualFree(memory, 0, MEM_RELEASE);
        err = GetLastError();
        wsprintfW(text, L"VirtualFree: %u; erro %lu\r\n", ok, err); record(text);
    }
    record(L"[FIM]\r\n");
    if (!CloseHandle(report)) failed = TRUE;
    MessageBoxW(NULL, failed ? L"Erro ao gravar relatorio AXDPxxx.TXT." : path, L"Axia diagnostico", MB_OK);
    ExitProcess(failed ? 1 : 0);
}
