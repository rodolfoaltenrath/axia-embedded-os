/* Read-only device-manager search for legacy DSK names, in one message. */
#define _WIN32_WCE 0x0600
#include <windows.h>

typedef HANDLE (WINAPI *FindFirstDeviceFn)(DeviceSearchType, LPCVOID, PDEVMGR_DEVICE_INFORMATION);
typedef BOOL (WINAPI *FindNextDeviceFn)(HANDLE, PDEVMGR_DEVICE_INFORMATION);

static DEVMGR_DEVICE_INFORMATION info;
static WCHAR text[256];

void WinMainCRTStartup(void)
{
    HMODULE core = GetModuleHandleW(L"coredll.dll");
    FindFirstDeviceFn first = NULL;
    FindNextDeviceFn next = NULL;
    HANDLE search;
    DWORD error = 0;
    unsigned int count = 0, shown = 0, pos = 0, i;

    if (core) {
        first = (FindFirstDeviceFn)GetProcAddressW(core, L"FindFirstDevice");
        next = (FindNextDeviceFn)GetProcAddressW(core, L"FindNextDevice");
    }
    if (!first || !next) {
        MessageBoxW(NULL, L"Consulta de dispositivos indisponivel.", L"Axia - Discos", MB_OK);
        ExitProcess(0);
    }
    info.dwSize = sizeof(info);
    search = first(DeviceSearchByLegacyName, L"DSK*", &info);
    if (search == INVALID_HANDLE_VALUE) {
        error = GetLastError();
    } else {
        do {
            count++;
            if (shown >= 8) continue;
            for (i = 0; i < 5 && info.szLegacyName[i]; i++)
                text[pos++] = info.szLegacyName[i];
            text[pos++] = L'\r';
            text[pos++] = L'\n';
            shown++;
            info.dwSize = sizeof(info);
        } while (next(search, &info));
        error = GetLastError();
        FindClose(search);
        if (error == ERROR_NO_MORE_ITEMS) error = 0;
    }
    wsprintfW(text + pos, L"Discos: %u (mostrados: %u)\r\nErro: %lu", count, shown, error);
    MessageBoxW(NULL, text, L"Axia - Discos", MB_OK);
    ExitProcess(0);
}
