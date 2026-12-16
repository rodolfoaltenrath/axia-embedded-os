/* Read-only Windows CE Storage Manager enumeration. No store is opened. */
#define _WIN32_WCE 0x0600
#include <windows.h>

/* The CE SDK is not present in CeGCC. 240 bytes is a candidate STOREINFO
 * ABI, not a claim that this build uses a particular layout. The report
 * records all returned bytes for independent decoding. */
#define STORE_INFO_BYTES 240
typedef HANDLE (WINAPI *FirstStoreFn)(void *);
typedef BOOL (WINAPI *NextStoreFn)(HANDLE, void *);
typedef BOOL (WINAPI *CloseStoreFn)(HANDLE);
static DWORD store_info[STORE_INFO_BYTES / sizeof(DWORD)];
static WCHAR line[256];
static WCHAR report_path[64];
static HANDLE report;
static BOOL write_error;
/* Windows Mobile GETRAWFRAMEBUFFER convention. Availability on this CE image
 * is unknown. The returned pointer, if any, belongs to this process. */
typedef struct {
    WORD format, bits_per_pixel;
    void *pointer;
    int x_stride, y_stride, width, height;
} RawFramebufferInfo;
static RawFramebufferInfo framebuffer_info;

static void record(const WCHAR *text)
{
    DWORD n, size = (DWORD)lstrlenW(text) * sizeof(WCHAR);
    if (write_error) return;
    if (!WriteFile(report, text, size, &n, NULL) || n != size || !FlushFileBuffers(report))
        write_error = TRUE;
}

static void clear_store(void)
{
    unsigned int i;
    for (i = 0; i < sizeof(store_info) / sizeof(store_info[0]); ++i) store_info[i] = 0;
    store_info[0] = STORE_INFO_BYTES;
}

static void display_info(void)
{
    HDC dc;
    int result;
    record(L"\r\n[Display: GDI e framebuffer opcional]\r\nObtendo DC...\r\n");
    dc = GetDC(NULL);
    if (!dc) {
        wsprintfW(line, L"GetDC falhou: %lu\r\n", GetLastError());
        record(line);
        return;
    }
    wsprintfW(line, L"GDI: %d x %d; bits por pixel %d; planos %d\r\n",
              GetDeviceCaps(dc, HORZRES), GetDeviceCaps(dc, VERTRES),
              GetDeviceCaps(dc, BITSPIXEL), GetDeviceCaps(dc, PLANES));
    record(line);
    record(L"Consultando GETRAWFRAMEBUFFER; sem ler ou escrever pixels...\r\n");
    SetLastError(0);
    result = ExtEscape(dc, 0x00020001, 0, NULL, sizeof(framebuffer_info), (LPSTR)&framebuffer_info);
    if (result > 0) {
        wsprintfW(line, L"GETRAWFRAMEBUFFER: resultado %d; formato %u; bpp %u; ponteiro virtual 0x%08lX\r\n",
                  result, framebuffer_info.format, framebuffer_info.bits_per_pixel, (DWORD)framebuffer_info.pointer);
        record(line);
        wsprintfW(line, L"Passos em bytes: x %d, y %d; dimensoes %d x %d\r\n",
                  framebuffer_info.x_stride, framebuffer_info.y_stride, framebuffer_info.width, framebuffer_info.height);
    } else wsprintfW(line, L"GETRAWFRAMEBUFFER: resultado %d; erro %lu\r\n", result, GetLastError());
    record(line);
    if (!ReleaseDC(NULL, dc)) { wsprintfW(line, L"ReleaseDC falhou: %lu\r\n", GetLastError()); record(line); }
}

void WinMainCRTStartup(void)
{
    HMODULE core;
    FirstStoreFn first;
    NextStoreFn next;
    CloseStoreFn close;
    HANDLE search;
    WORD bom = 0xfeff;
    DWORD count = 0, n, error = 0;
    unsigned int i;
    for (i = 0; i < 1000; ++i) {
        wsprintfW(report_path, L"\\ResidentFlash\\AXST%03u.TXT", i);
        report = CreateFileW(report_path, GENERIC_WRITE, FILE_SHARE_READ,
                             NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
        if (report != INVALID_HANDLE_VALUE || GetLastError() != ERROR_FILE_EXISTS) break;
    }
    if (report == INVALID_HANDLE_VALUE) {
        MessageBoxW(NULL, L"Nao foi possivel criar o relatorio AXSTxxx.TXT.", L"Axia armazenamento", MB_OK);
        ExitProcess(1);
    }
    if (!WriteFile(report, &bom, sizeof(bom), &n, NULL) || n != sizeof(bom)) write_error = TRUE;
    record(L"Axia: enumeracao de stores em modo somente consulta.\r\n");
    display_info();
    core = GetModuleHandleW(L"coredll.dll");
    first = core ? (FirstStoreFn)GetProcAddressW(core, L"FindFirstStore") : NULL;
    next = core ? (NextStoreFn)GetProcAddressW(core, L"FindNextStore") : NULL;
    close = core ? (CloseStoreFn)GetProcAddressW(core, L"FindCloseStore") : NULL;
    wsprintfW(line, L"APIs: primeira %u, proxima %u, fechar %u; tamanho candidato %u\r\n",
              first != NULL, next != NULL, close != NULL, STORE_INFO_BYTES);
    record(line);
    if (!first || !next || !close) {
        record(L"APIs indisponiveis; nenhuma busca executada.\r\n");
    } else {
        clear_store();
        record(L"Chamando FindFirstStore...\r\n");
        search = first(store_info);
        if (!search || search == INVALID_HANDLE_VALUE) {
            error = GetLastError();
            wsprintfW(line, L"FindFirstStore falhou: erro %lu\r\n", error);
            record(line);
        } else {
            for (;;) {
                wsprintfW(line, L"\r\nStore %lu: palavras brutas little-endian\r\n", count);
                record(line);
                for (i = 0; i < STORE_INFO_BYTES / sizeof(DWORD); i += 4) {
                    wsprintfW(line, L"%03X: %08lX %08lX %08lX %08lX\r\n",
                              i * 4, store_info[i], store_info[i + 1], store_info[i + 2], store_info[i + 3]);
                    record(line);
                }
                if (++count >= 32) { record(L"Limite de 32 stores atingido.\r\n"); break; }
                clear_store();
                if (!next(search, store_info)) { error = GetLastError(); break; }
            }
            if (!close(search)) { wsprintfW(line, L"FindCloseStore falhou: %lu\r\n", GetLastError()); record(line); }
            wsprintfW(line, L"Stores: %lu; codigo final: %lu\r\n", count, error);
            record(line);
        }
    }
    record(L"[FIM]\r\n");
    CloseHandle(report);
    MessageBoxW(NULL, write_error ? L"Erro ao gravar relatorio AXSTxxx.TXT." : report_path,
                L"Axia armazenamento", MB_OK);
    ExitProcess(write_error ? 1 : 0);
}
