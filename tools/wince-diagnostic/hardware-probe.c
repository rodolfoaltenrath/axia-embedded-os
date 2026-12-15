/* Isolate Windows CE hardware queries. No files or settings are changed. */
#include <windows.h>

void WinMainCRTStartup(void)
{
    SYSTEM_INFO system;
    MEMORYSTATUS memory;
    WCHAR text[256];
    int width, height;

    MessageBoxW(NULL, L"Proxima consulta: processador. Toque OK.", L"Axia - CPU", MB_OK);
    GetSystemInfo(&system);
    wsprintfW(text, L"Tipo: %lu\r\nNivel: %u\r\nRevisao: %u",
              system.dwProcessorType, (unsigned)system.wProcessorLevel,
              (unsigned)system.wProcessorRevision);
    MessageBoxW(NULL, text, L"Axia - CPU resultado", MB_OK);

    MessageBoxW(NULL, L"Proxima consulta: memoria. Toque OK.", L"Axia - RAM", MB_OK);
    memory.dwLength = sizeof(memory);
    GlobalMemoryStatus(&memory);
    wsprintfW(text, L"Total reportado: %lu MiB\r\nDisponivel: %lu MiB",
              memory.dwTotalPhys >> 20, memory.dwAvailPhys >> 20);
    MessageBoxW(NULL, text, L"Axia - RAM resultado", MB_OK);

    MessageBoxW(NULL, L"Proxima consulta: tela. Toque OK.", L"Axia - Tela", MB_OK);
    width = GetSystemMetrics(SM_CXSCREEN);
    height = GetSystemMetrics(SM_CYSCREEN);
    wsprintfW(text, L"Resolucao: %d x %d pixels", width, height);
    MessageBoxW(NULL, text, L"Axia - Tela resultado", MB_OK);
    ExitProcess(0);
}
