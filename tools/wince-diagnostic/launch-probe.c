/* Standalone launch probe: only display a message and exit. */
#include <windows.h>

void WinMainCRTStartup(void)
{
    MessageBoxW(NULL, L"O GPS conseguiu abrir o teste Axia.", L"Axia - teste", MB_OK);
    ExitProcess(0);
}
