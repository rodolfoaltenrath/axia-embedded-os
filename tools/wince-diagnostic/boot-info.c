/* Read-only optional Windows CE bootloader metadata; no image is read. */
#include <windows.h>
#include <winioctl.h>

#define AXIA_IOCTL_HAL_GET_BOOTLOADER_PARAMS \
    CTL_CODE(FILE_DEVICE_HAL, 57, METHOD_BUFFERED, FILE_ANY_ACCESS)

typedef struct {
    DWORD start_address;
    DWORD size;
    DWORD rom_offset;
} AxiaEbootParams;

extern BOOL WINAPI KernelIoControl(DWORD, LPVOID, DWORD, LPVOID, DWORD, LPDWORD);
static AxiaEbootParams boot;

void WinMainCRTStartup(void)
{
    WCHAR text[256];
    DWORD returned = 0;
    BOOL ok = KernelIoControl(AXIA_IOCTL_HAL_GET_BOOTLOADER_PARAMS, NULL, 0,
                              &boot, sizeof(boot), &returned);
    if (!ok) {
        wsprintfW(text, L"Consulta indisponivel.\r\nErro: %lu", GetLastError());
    } else if (returned < sizeof(boot)) {
        wsprintfW(text, L"Resposta incompleta.\r\nBytes informados: %lu", returned);
    } else {
        wsprintfW(text, L"Endereco informado: 0x%08lX\r\nTamanho: %lu bytes\r\n"
                  L"Deslocamento ROM: 0x%08lX",
                  boot.start_address, boot.size, boot.rom_offset);
    }
    MessageBoxW(NULL, text, L"Axia - Boot", MB_OK);
    ExitProcess(0);
}
