/* Enumerate root directories only; no file contents or device writes. */
#include <windows.h>

#define MAX_SHOWN 8
#define NAME_LIMIT 20

static WIN32_FIND_DATAW entry;
static WCHAR text[512];

void WinMainCRTStartup(void)
{
    HANDLE search;
    DWORD error = 0;
    unsigned int count = 0, shown = 0, pos = 0, i;
    BOOL truncated = FALSE;

    search = FindFirstFileW(L"\\*", &entry);
    if (search == INVALID_HANDLE_VALUE) {
        error = GetLastError();
    } else {
        do {
            if (!(entry.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) ||
                (entry.cFileName[0] == L'.' &&
                 (entry.cFileName[1] == 0 ||
                  (entry.cFileName[1] == L'.' && entry.cFileName[2] == 0))))
                continue;
            count++;
            if (shown >= MAX_SHOWN) continue;
            text[pos++] = L'\\';
            for (i = 0; i < NAME_LIMIT && entry.cFileName[i]; i++)
                text[pos++] = entry.cFileName[i];
            if (entry.cFileName[i]) {
                text[pos++] = L'~';
                truncated = TRUE;
            }
            text[pos++] = L'\r';
            text[pos++] = L'\n';
            shown++;
        } while (FindNextFileW(search, &entry));
        error = GetLastError();
        FindClose(search);
        if (error == ERROR_NO_MORE_FILES) error = 0;
    }
    text[pos] = 0;
    wsprintfW(text + pos, L"Pastas: %u (mostradas: %u)%s\r\nErro: %lu",
              count, shown, truncated ? L"; ~ = nome cortado" : L"", error);
    MessageBoxW(NULL, text, L"Axia - Raiz CE", MB_OK);
    ExitProcess(0);
}
