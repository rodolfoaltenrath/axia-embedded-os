/* Read-only Windows CE OEM processor information query. */
#include <windows.h>
#include <winioctl.h>

#define AXIA_IOCTL_PROCESSOR_INFORMATION CTL_CODE(FILE_DEVICE_HAL, 25, METHOD_BUFFERED, FILE_ANY_ACCESS)

typedef struct {
    WORD version;
    WCHAR core[40];
    WORD core_revision;
    WCHAR name[40];
    WORD processor_revision;
    WCHAR catalog[100];
    WCHAR vendor[100];
    DWORD instruction_set;
    DWORD clock_speed;
} AxiaProcessorInfo;

extern BOOL WINAPI KernelIoControl(DWORD, LPVOID, DWORD, LPVOID, DWORD, LPDWORD);
static AxiaProcessorInfo info;

void WinMainCRTStartup(void)
{
    WCHAR text[512];
    DWORD returned = 0;
    BOOL ok;

    info.version = 1;
    ok = KernelIoControl(AXIA_IOCTL_PROCESSOR_INFORMATION, NULL, 0,
                         &info, sizeof(info), &returned);
    if (!ok) {
        wsprintfW(text, L"Consulta nao disponivel.\r\nErro: %lu", GetLastError());
    } else {
        info.core[39] = 0;
        info.name[39] = 0;
        info.vendor[99] = 0;
        wsprintfW(text, L"Nucleo: %s\r\nProcessador: %s\r\nFabricante: %s\r\n"
                  L"Instrucoes: 0x%08lX\r\nClock informado: %lu",
                  info.core, info.name, info.vendor, info.instruction_set,
                  info.clock_speed);
    }
    MessageBoxW(NULL, text, L"Axia - Identificacao CPU", MB_OK);
    ExitProcess(0);
}
