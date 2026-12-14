/* Read-only Windows CE diagnostic. No files, registry or device state are changed. */
#include <windows.h>

int WINAPI WinMain(HINSTANCE instance, HINSTANCE previous, LPWSTR command, int show)
{
    OSVERSIONINFO version;
    SYSTEM_INFO system;
    MEMORYSTATUS memory;
    WCHAR message[768];
    WCHAR oem[128];
    WCHAR platform[128];
    int width, height;
    (void)instance; (void)previous; (void)command; (void)show;

    ZeroMemory(&version, sizeof(version));
    ZeroMemory(&system, sizeof(system));
    ZeroMemory(&memory, sizeof(memory));
    version.dwOSVersionInfoSize = sizeof(version);
    memory.dwLength = sizeof(memory);
    if (!GetVersionEx(&version)) {
        MessageBox(NULL, TEXT("Nao foi possivel obter a versao do Windows CE."), TEXT("Axia diagnostico"), MB_OK);
    } else {
        wsprintf(message, TEXT("Windows CE: %lu.%lu (build %lu)\r\nPlataforma ID: %lu"),
                 version.dwMajorVersion, version.dwMinorVersion, version.dwBuildNumber, version.dwPlatformId);
        MessageBox(NULL, message, TEXT("Axia - Sistema 1/3"), MB_OK);
    }
    GetSystemInfo(&system);
    GlobalMemoryStatus(&memory);
    width = GetSystemMetrics(SM_CXSCREEN);
    height = GetSystemMetrics(SM_CYSCREEN);
    wsprintf(message, TEXT("Tela: %d x %d pixels\r\nRAM reportada: %lu MiB\r\nRAM disponivel: %lu MiB\r\nCPU tipo: %lu\r\nCPU nivel: %u\r\nCPU revisao: %u"),
             width, height, memory.dwTotalPhys >> 20, memory.dwAvailPhys >> 20,
             system.dwProcessorType, (unsigned)system.wProcessorLevel, (unsigned)system.wProcessorRevision);
    MessageBox(NULL, message, TEXT("Axia - Hardware 2/3"), MB_OK);

    oem[0] = 0;
    platform[0] = 0;
    if (!SystemParametersInfo(SPI_GETOEMINFO, 127, oem, 0)) lstrcpy(oem, TEXT("Indisponivel"));
    if (!SystemParametersInfo(SPI_GETPLATFORMTYPE, 127, platform, 0)) lstrcpy(platform, TEXT("Indisponivel"));
    oem[127] = 0;
    platform[127] = 0;
    wsprintf(message, TEXT("Fabricante/modelo: %s\r\nPlataforma: %s\r\n\r\nToque OK para sair."), oem, platform);
    MessageBox(NULL, message, TEXT("Axia - Identificacao 3/3"), MB_OK);
    return 0;
}
