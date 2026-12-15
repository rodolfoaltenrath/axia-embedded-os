/* Read-only Windows CE platform identity, displayed in a single message. */
#include <windows.h>

static OSVERSIONINFO version;
static WCHAR oem[128];
static WCHAR platform[128];
static WCHAR text[512];

void WinMainCRTStartup(void)
{
    const WCHAR *oem_text = L"Indisponivel";
    const WCHAR *platform_text = L"Indisponivel";
    BOOL version_ok;

    version.dwOSVersionInfoSize = sizeof(version);
    version_ok = GetVersionExW(&version);
    if (SystemParametersInfoW(SPI_GETOEMINFO, 128, oem, 0) && oem[0]) {
        oem[127] = 0;
        oem_text = oem;
    }
    if (SystemParametersInfoW(SPI_GETPLATFORMTYPE, 128, platform, 0) && platform[0]) {
        platform[127] = 0;
        platform_text = platform;
    }
    wsprintfW(text, L"Windows CE: %lu.%lu (build %lu)%s\r\n"
              L"OEM: %s\r\nPlataforma: %s",
              version.dwMajorVersion, version.dwMinorVersion, version.dwBuildNumber,
              version_ok ? L"" : L" (indisponivel)", oem_text, platform_text);
    MessageBoxW(NULL, text, L"Axia - Plataforma", MB_OK);
    ExitProcess(0);
}
