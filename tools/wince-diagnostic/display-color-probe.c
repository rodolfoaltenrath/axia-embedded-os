/* Windows CE GDI visual test; does not address framebuffer hardware. */
#define _WIN32_WCE 0x0600
#include <windows.h>

static WCHAR path[64], line[192];
static HANDLE report;
static BOOL failed;
static struct { BITMAPINFOHEADER header; DWORD masks[3]; } info;

static void record(const WCHAR *s) {
    DWORD n, size = lstrlenW(s) * sizeof(WCHAR);
    if (!failed && (!WriteFile(report, s, size, &n, NULL) || n != size || !FlushFileBuffers(report))) failed = TRUE;
}

void WinMainCRTStartup(void) {
    DWORD i, n, error, y, x, bar;
    WORD bom = 0xfeff;
    HDC screen, memory;
    HBITMAP bitmap;
    HGDIOBJ old;
    void *bits;
    BOOL ok;
    static const WORD colors[4] = { 0xf800, 0x07e0, 0x001f, 0xffff };
    report = INVALID_HANDLE_VALUE;
    for (i = 0; i < 1000; ++i) {
        wsprintfW(path, L"\\ResidentFlash\\AXDP%03u.TXT", i);
        report = CreateFileW(path, GENERIC_WRITE, FILE_SHARE_READ, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
        if (report != INVALID_HANDLE_VALUE || GetLastError() != ERROR_FILE_EXISTS) break;
    }
    if (report == INVALID_HANDLE_VALUE) {
        MessageBoxW(NULL, L"Nao foi possivel criar AXDPxxx.TXT.", L"Axia cores", MB_OK);
        ExitProcess(1);
    }
    if (!WriteFile(report, &bom, sizeof(bom), &n, NULL) || n != sizeof(bom)) failed = TRUE;
    record(L"Axia: teste visual de cores RGB565 pelo GDI\r\n");
    info.header.biSize = sizeof(BITMAPINFOHEADER);
    info.header.biWidth = 480; info.header.biHeight = 272;
    info.header.biPlanes = 1; info.header.biBitCount = 16; info.header.biCompression = BI_BITFIELDS;
    info.masks[0] = 0xf800; info.masks[1] = 0x07e0; info.masks[2] = 0x001f;
    bits = NULL;
    SetLastError(0);
    bitmap = CreateDIBSection(NULL, (BITMAPINFO *)&info, DIB_RGB_COLORS, &bits, NULL, 0);
    error = GetLastError();
    wsprintfW(line, L"CreateDIBSection: %u; bits %u; erro %lu\r\n", bitmap != NULL, bits != NULL, error); record(line);
    if (bitmap && bits) {
        WORD *pixel = (WORD *)bits;
        for (y = 0; y < 272; ++y)
            for (bar = 0; bar < 4; ++bar)
                for (x = 0; x < 120; ++x)
                    *pixel++ = colors[bar];
        screen = GetDC(NULL);
        wsprintfW(line, L"GetDC: %u\r\n", screen != NULL); record(line);
        if (screen) {
            memory = CreateCompatibleDC(screen);
            wsprintfW(line, L"CreateCompatibleDC: %u\r\n", memory != NULL); record(line);
            if (memory) {
                old = SelectObject(memory, bitmap);
                wsprintfW(line, L"SelectObject: %u\r\n", old != NULL && old != (HGDIOBJ)-1); record(line);
                if (old && old != (HGDIOBJ)-1) {
                    record(L"Apresentando 4 faixas: vermelho, verde, azul, branco, da esquerda para a direita.\r\n");
                    SetLastError(0);
                    ok = BitBlt(screen, 0, 0, 480, 272, memory, 0, 0, SRCCOPY);
                    error = GetLastError();
                    wsprintfW(line, L"BitBlt: %u; erro %lu\r\n", ok, error); record(line);
                    if (ok) {
                        record(L"Aguardando confirmacao visual...\r\n");
                        MessageBoxW(NULL, L"Confira as faixas ao fundo e toque OK.", L"Axia cores", MB_OK);
                        record(L"Confirmacao visual recebida.\r\n");
                    }
                    ok = SelectObject(memory, old) != NULL;
                    wsprintfW(line, L"Restaurar objeto: %u\r\n", ok); record(line);
                }
                ok = DeleteDC(memory);
                wsprintfW(line, L"DeleteDC: %u\r\n", ok); record(line);
            }
            ok = ReleaseDC(NULL, screen);
            wsprintfW(line, L"ReleaseDC: %u\r\n", ok); record(line);
        }
    }
    if (bitmap) {
        ok = DeleteObject(bitmap);
        wsprintfW(line, L"DeleteObject: %u\r\n", ok); record(line);
    }
    record(L"[FIM]\r\n");
    if (!CloseHandle(report)) failed = TRUE;
    MessageBoxW(NULL, failed ? L"Erro ao gravar relatorio." : path, L"Axia cores", MB_OK);
    ExitProcess(failed ? 1 : 0);
}
