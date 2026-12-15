/* Read-only Windows CE display enumeration; no display settings are changed. */
#include <windows.h>

static DEVMODEW mode;
static DISPLAY_DEVICEW device;
static WCHAR text[512];

void WinMainCRTStartup(void)
{
    const WCHAR *name = L"Indisponivel";
    const WCHAR *description = L"Indisponivel";
    BOOL has_mode, has_device;

    mode.dmSize = sizeof(mode);
    mode.dmDriverExtra = 0;
    device.cb = sizeof(device);
    has_mode = EnumDisplaySettings(NULL, ENUM_CURRENT_SETTINGS, &mode);
    has_device = EnumDisplayDevices(NULL, 0, &device, 0);
    if (has_device) {
        device.DeviceName[31] = 0;
        device.DeviceString[127] = 0;
        if (device.DeviceName[0]) name = device.DeviceName;
        if (device.DeviceString[0]) description = device.DeviceString;
    }
    if (has_mode) {
        wsprintfW(text, L"Tela: %lu x %lu\r\nProfundidade: %lu bits\r\n"
                  L"Dispositivo: %s\r\nDescricao: %s",
                  mode.dmPelsWidth, mode.dmPelsHeight, mode.dmBitsPerPel,
                  name, description);
    } else {
        wsprintfW(text, L"Modo de tela indisponivel.\r\n"
                  L"Dispositivo: %s\r\nDescricao: %s", name, description);
    }
    MessageBoxW(NULL, text, L"Axia - Display", MB_OK);
    ExitProcess(0);
}
