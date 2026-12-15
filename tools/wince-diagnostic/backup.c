/* Copy the hidden flash folders to a new \ResidentFlash\AXIABKP folder for
 * offline study. Sources are only read; nothing existing is overwritten.
 * This is a file copy, not a firmware image. */
#define _WIN32_WCE 0x0600
#include <windows.h>

#define MAX_DEPTH 8
#define MAX_ENTRIES 2000
#define MAX_TOTAL (256UL * 1024 * 1024)
#define FREE_MARGIN (64UL * 1024 * 1024)

/* Static buffers keep the recursive stack frames small. */
static HANDLE report;
static BOOL write_failed, limited;
static WCHAR line[1200];
static WCHAR destination[64];
static WCHAR source_path[MAX_DEPTH][MAX_PATH];
static WCHAR target_path[MAX_DEPTH][MAX_PATH];
static WCHAR pattern[MAX_PATH], file_source[MAX_PATH], file_target[MAX_PATH];
static WIN32_FIND_DATAW entry[MAX_DEPTH];
static DWORD entries, copied, failed, total;

static void record(const WCHAR *text)
{
    DWORD bytes = (DWORD)lstrlenW(text) * sizeof(WCHAR), done = 0;
    if (write_failed) return;
    if (!WriteFile(report, text, bytes, &done, NULL) || done != bytes ||
        !FlushFileBuffers(report)) write_failed = TRUE;
}

static BOOL join(WCHAR *out, const WCHAR *folder, const WCHAR *name)
{
    if (lstrlenW(folder) + 1 + lstrlenW(name) >= MAX_PATH) return FALSE;
    wsprintfW(out, L"%s\\%s", folder, name);
    return TRUE;
}

static BOOL make_folder(const WCHAR *path)
{
    if (CreateDirectoryW(path, NULL)) return TRUE;
    wsprintfW(line, L"ERRO %lu ao criar %s\r\n", GetLastError(), path);
    record(line);
    failed++;
    return FALSE;
}

static void copy_one(const WCHAR *source, const WCHAR *target,
                     DWORD size_high, DWORD size)
{
    ULARGE_INTEGER available, capacity, unused;
    if (size_high || size > MAX_TOTAL - total) {
        limited = TRUE;
        wsprintfW(line, L"IGNORADO (limite de tamanho) %s: %lu bytes\r\n", source, size);
        record(line);
        return;
    }
    if (!GetDiskFreeSpaceExW(L"\\ResidentFlash", &available, &capacity, &unused) ||
        (!available.HighPart && (available.LowPart < FREE_MARGIN ||
                                 available.LowPart - FREE_MARGIN < size))) {
        failed++;
        wsprintfW(line, L"ERRO espaco livre insuficiente para %s\r\n", source);
        record(line);
        return;
    }
    if (CopyFileW(source, target, TRUE)) {
        copied++;
        total += size;
        wsprintfW(line, L"OK %s: %lu bytes\r\n", source, size);
    } else {
        failed++;
        wsprintfW(line, L"ERRO %lu %s: %lu bytes\r\n", GetLastError(), source, size);
    }
    record(line);
}

static void walk(int depth)
{
    HANDLE search;
    DWORD error;
    const WCHAR *name;
    BOOL stopped = FALSE;
    if (!join(pattern, source_path[depth], L"*")) return;
    search = FindFirstFileW(pattern, &entry[depth]);
    if (search == INVALID_HANDLE_VALUE) {
        error = GetLastError();
        if (error != ERROR_NO_MORE_FILES && error != ERROR_FILE_NOT_FOUND) {
            failed++;
            wsprintfW(line, L"ERRO %lu ao listar %s\r\n", error, source_path[depth]);
            record(line);
        }
        return;
    }
    do {
        if (entries >= MAX_ENTRIES) {
            limited = stopped = TRUE;
            break;
        }
        entry[depth].cFileName[MAX_PATH - 1] = 0;
        name = entry[depth].cFileName;
        if (!lstrcmpW(name, L".") || !lstrcmpW(name, L"..")) continue;
        entries++;
        if (entry[depth].dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) {
            if (depth + 1 >= MAX_DEPTH ||
                !join(source_path[depth + 1], source_path[depth], name) ||
                !join(target_path[depth + 1], target_path[depth], name)) {
                limited = TRUE;
                wsprintfW(line, L"IGNORADO (profundidade ou caminho longo) %s\r\n", name);
                record(line);
                continue;
            }
            if (make_folder(target_path[depth + 1])) walk(depth + 1);
        } else if (join(file_source, source_path[depth], name) &&
                   join(file_target, target_path[depth], name)) {
            copy_one(file_source, file_target, entry[depth].nFileSizeHigh,
                     entry[depth].nFileSizeLow);
        } else {
            limited = TRUE;
            wsprintfW(line, L"IGNORADO (caminho longo) %s\r\n", name);
            record(line);
        }
    } while (FindNextFileW(search, &entry[depth]));
    error = stopped ? ERROR_NO_MORE_FILES : GetLastError();
    FindClose(search);
    if (error != ERROR_NO_MORE_FILES) {
        failed++;
        wsprintfW(line, L"ERRO %lu: listagem incompleta de %s\r\n", error, source_path[depth]);
        record(line);
    }
}

static void copy_tree(const WCHAR *source, const WCHAR *folder)
{
    wsprintfW(line, L"\r\n[%s]\r\n", source);
    record(line);
    lstrcpyW(source_path[0], source);
    if (join(target_path[0], destination, folder) && make_folder(target_path[0]))
        walk(0);
}

/* Full copies of the build texts; the inventory only kept a prefix. */
static void copy_build_texts(void)
{
    static const WCHAR *names[] = { L"ceconfig.h", L"BSPVersion.txt", L"BSPCodebase.txt" };
    DWORD i;
    record(L"\r\n[\\Binfs_Part]\r\n");
    if (!join(target_path[0], destination, L"Binfs_Part") || !make_folder(target_path[0]))
        return;
    for (i = 0; i < sizeof(names) / sizeof(names[0]); i++) {
        HANDLE search;
        if (!join(file_source, L"\\Binfs_Part", names[i]) ||
            !join(file_target, target_path[0], names[i]))
            continue;
        search = FindFirstFileW(file_source, &entry[0]);
        if (search == INVALID_HANDLE_VALUE) {
            failed++;
            wsprintfW(line, L"ERRO %lu %s\r\n", GetLastError(), file_source);
            record(line);
            continue;
        }
        FindClose(search);
        copy_one(file_source, file_target, entry[0].nFileSizeHigh,
                 entry[0].nFileSizeLow);
    }
}

void WinMainCRTStartup(void)
{
    DWORD n, written;
    WORD bom = 0xfeff;
    /* A run always uses a folder that did not exist before. */
    for (n = 0; n < 10; n++) {
        if (n == 0) lstrcpyW(destination, L"\\ResidentFlash\\AXIABKP");
        else wsprintfW(destination, L"\\ResidentFlash\\AXIABKP%lu", n);
        if (CreateDirectoryW(destination, NULL)) break;
    }
    report = INVALID_HANDLE_VALUE;
    if (n < 10 && join(file_target, destination, L"RELATORIO.TXT"))
        report = CreateFileW(file_target, GENERIC_WRITE, FILE_SHARE_READ, NULL,
                             CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    if (report == INVALID_HANDLE_VALUE) {
        wsprintfW(line, L"Nao foi possivel criar a copia. Erro %lu", GetLastError());
        MessageBoxW(NULL, line, L"Axia - Copia", MB_OK);
        ExitProcess(1);
    }
    if (!WriteFile(report, &bom, sizeof(bom), &written, NULL) || written != sizeof(bom))
        write_failed = TRUE;
    record(L"Axia - copia de arquivos; nao e imagem do firmware.\r\n");
    copy_tree(L"\\ResidentFlash2", L"ResidentFlash2");
    copy_tree(L"\\ResidentFlash3", L"ResidentFlash3");
    copy_build_texts();
    wsprintfW(line, L"\r\nArquivos copiados: %lu; erros: %lu; bytes: %lu%s\r\n[FIM DA COPIA]\r\n",
              copied, failed, total, limited ? L"; limite atingido" : L"");
    record(line);
    CloseHandle(report);
    wsprintfW(line, L"%s\r\nCopiados: %lu\r\nErros: %lu%s", destination, copied, failed,
              write_failed ? L"\r\nFalha ao gravar o relatorio" : L"");
    MessageBoxW(NULL, line, L"Axia - Copia", MB_OK);
    ExitProcess(write_failed ? 1 : 0);
}
