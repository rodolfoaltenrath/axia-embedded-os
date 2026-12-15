/* One Windows CE message with CPU, memory and display information. */
#include <windows.h>

void WinMainCRTStartup(void)
{
    SYSTEM_INFO system;
    MEMORYSTATUS memory;
    WCHAR text[320];
    int width, height;

    GetSystemInfo(&system);
    memory.dwLength = sizeof(memory);
    GlobalMemoryStatus(&memory);
    width = GetSystemMetrics(SM_CXSCREEN);
    height = GetSystemMetrics(SM_CYSCREEN);
    wsprintfW(text,
              L"CPU tipo: %lu\r\nCPU nivel: %u\r\nCPU revisao: %u\r\n"
              L"RAM total: %lu MiB\r\nRAM disponivel: %lu MiB\r\n"
              L"Tela: %d x %d pixels",
              system.dwProcessorType, (unsigned)system.wProcessorLevel,
              (unsigned)system.wProcessorRevision, memory.dwTotalPhys >> 20,
              memory.dwAvailPhys >> 20, width, height);
    MessageBoxW(NULL, text, L"Axia - Hardware", MB_OK);
    ExitProcess(0);
}
