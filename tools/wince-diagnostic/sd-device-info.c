/* Inspect registered device names and registry paths, without opening them. */
#define _WIN32_WCE 0x0600
#include <windows.h>

typedef HANDLE (WINAPI *FindFirstDeviceFn)(DeviceSearchType, LPCVOID, PDEVMGR_DEVICE_INFORMATION);
static DEVMGR_DEVICE_INFORMATION info;
static WCHAR text[512];

static void append_device(FindFirstDeviceFn first, const WCHAR *name)
{
    HANDLE search;
    DWORD error;
    size_t length, start;
    info.dwSize = sizeof(info);
    search = first(DeviceSearchByLegacyName, name, &info);
    if (search == INVALID_HANDLE_VALUE) {
        error = GetLastError();
        wsprintfW(text + lstrlenW(text), L"%s: erro %lu\r\n", name, error);
        return;
    }
    info.szDeviceKey[MAX_PATH - 1] = 0;
    length = lstrlenW(info.szDeviceKey);
    start = length > 54 ? length - 54 : 0;
    wsprintfW(text + lstrlenW(text), L"%s:\r\n%s%s\r\n", name,
              start ? L"~" : L"", length ? info.szDeviceKey + start : L"indisponivel");
    FindClose(search);
}

void WinMainCRTStartup(void)
{
    HMODULE core = GetModuleHandleW(L"coredll.dll");
    FindFirstDeviceFn first = core ?
        (FindFirstDeviceFn)GetProcAddressW(core, L"FindFirstDevice") : NULL;
    if (!first) {
        MessageBoxW(NULL, L"Consulta indisponivel.", L"Axia - SD", MB_OK);
        ExitProcess(0);
    }
    append_device(first, L"SDC1:");
    append_device(first, L"SDH1:");
    MessageBoxW(NULL, text, L"Axia - SD", MB_OK);
    ExitProcess(0);
}
