/* Read two named CE registry values; do not open devices or write anything. */
#include <windows.h>

static WCHAR text[512];
static WCHAR dll[80];

static void append_dll(const WCHAR *name, const WCHAR *path)
{
    HKEY key;
    DWORD type = 0, bytes = sizeof(dll);
    LONG result = RegOpenKeyExW(HKEY_LOCAL_MACHINE, path, 0, KEY_READ, &key);
    if (result == ERROR_SUCCESS) {
        dll[0] = 0;
        result = RegQueryValueExW(key, L"Dll", NULL, &type, (BYTE *)dll, &bytes);
        RegCloseKey(key);
        if (result == ERROR_SUCCESS && type == REG_SZ) {
            dll[79] = 0;
            if (dll[0]) {
                wsprintfW(text + lstrlenW(text), L"%s: %s\r\n", name, dll);
                return;
            }
        }
    }
    wsprintfW(text + lstrlenW(text), L"%s: erro %ld tipo %lu\r\n", name, result, type);
}

void WinMainCRTStartup(void)
{
    append_dll(L"SDC1", L"Drivers\\BuiltIn\\SDBusDriver");
    append_dll(L"SDH1", L"Drivers\\BuiltIn\\COLUMBUS_SDHC");
    MessageBoxW(NULL, text, L"Axia - Drivers SD", MB_OK);
    ExitProcess(0);
}
