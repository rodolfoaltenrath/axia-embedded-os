/* Display a simulator-generated 480x272 24-bit BMP through CE GDI. */
#define _WIN32_WCE 0x0600
#include <windows.h>
static WCHAR path[64], line[160];
static HANDLE report;
static BOOL failed;
static BYTE header[54], row[1440];
static struct { BITMAPINFOHEADER header; DWORD masks[3]; } info;
static DWORD u32(unsigned int at) { return (DWORD)header[at] | ((DWORD)header[at+1]<<8) | ((DWORD)header[at+2]<<16) | ((DWORD)header[at+3]<<24); }
static void record(const WCHAR *s) {
    DWORD n, size = lstrlenW(s) * sizeof(WCHAR);
    if (!failed && (!WriteFile(report, s, size, &n, NULL) || n != size || !FlushFileBuffers(report))) failed = TRUE;
}
void WinMainCRTStartup(void) {
    DWORD i, y, x, n, error;
    WORD bom = 0xfeff;
    HANDLE image;
    HBITMAP bitmap = NULL;
    HDC screen, memory;
    HGDIOBJ old;
    void *bits = NULL;
    BOOL ok, loaded = FALSE;
    report = INVALID_HANDLE_VALUE;
    for (i=0; i<1000; ++i) {
        wsprintfW(path, L"\\ResidentFlash\\AXDP%03u.TXT", i);
        report=CreateFileW(path,GENERIC_WRITE,FILE_SHARE_READ,NULL,CREATE_NEW,FILE_ATTRIBUTE_NORMAL,NULL);
        if (report!=INVALID_HANDLE_VALUE || GetLastError()!=ERROR_FILE_EXISTS) break;
    }
    if (report==INVALID_HANDLE_VALUE) { MessageBoxW(NULL,L"Nao foi possivel criar AXDPxxx.TXT.",L"Axia painel",MB_OK); ExitProcess(1); }
    if (!WriteFile(report,&bom,sizeof(bom),&n,NULL) || n!=sizeof(bom)) failed=TRUE;
    record(L"Axia: imagem estatica do painel Rust com dados simulados\r\n");
    image=CreateFileW(L"\\ResidentFlash\\AXFRM000.BMP",GENERIC_READ,FILE_SHARE_READ,NULL,OPEN_EXISTING,FILE_ATTRIBUTE_NORMAL,NULL);
    if (image==INVALID_HANDLE_VALUE) { wsprintfW(line,L"Abrir imagem falhou: %lu\r\n",GetLastError()); record(line); }
    else {
        ok=ReadFile(image,header,sizeof(header),&n,NULL);
        if (!ok || n!=sizeof(header) || header[0]!='B' || header[1]!='M' || u32(10)!=54 || u32(14)!=40 || u32(18)!=480 || u32(22)!=272 || header[26]!=1 || header[27]!=0 || header[28]!=24 || header[29]!=0 || u32(30)!=0) record(L"Cabecalho BMP invalido ou nao suportado.\r\n");
        else {
            info.header.biSize=sizeof(BITMAPINFOHEADER); info.header.biWidth=480; info.header.biHeight=272;
            info.header.biPlanes=1; info.header.biBitCount=16; info.header.biCompression=BI_BITFIELDS;
            info.masks[0]=0xf800; info.masks[1]=0x07e0; info.masks[2]=0x001f;
            bitmap=CreateDIBSection(NULL,(BITMAPINFO *)&info,DIB_RGB_COLORS,&bits,NULL,0);
            wsprintfW(line,L"CreateDIBSection: %u; bits %u\r\n",bitmap!=NULL,bits!=NULL); record(line);
            if (bitmap && bits) {
                WORD *out=(WORD *)bits;
                loaded=TRUE;
                for (y=0;y<272;++y) {
                    if (!ReadFile(image,row,sizeof(row),&n,NULL) || n!=sizeof(row)) { loaded=FALSE; break; }
                    for (x=0;x<1440;x+=3) *out++=(WORD)(((row[x+2]>>3)<<11)|((row[x+1]>>2)<<5)|(row[x]>>3));
                }
                wsprintfW(line,L"Linhas lidas: %lu; imagem completa: %u\r\n",y,loaded); record(line);
            }
        }
        CloseHandle(image);
    }
    if (loaded) {
        screen=GetDC(NULL);
        if (screen) {
            memory=CreateCompatibleDC(screen);
            if (memory) {
                old=SelectObject(memory,bitmap);
                if (old && old!=(HGDIOBJ)-1) {
                    SetLastError(0); ok=BitBlt(screen,0,0,480,272,memory,0,0,SRCCOPY); error=GetLastError();
                    wsprintfW(line,L"BitBlt: %u; erro %lu\r\n",ok,error); record(line);
                    if (ok) { record(L"Aguardando confirmacao visual...\r\n"); MessageBoxW(NULL,L"Confira o painel ao fundo e toque OK.",L"Axia painel",MB_OK); record(L"Confirmacao recebida.\r\n"); }
                    SelectObject(memory,old);
                } else record(L"SelectObject falhou.\r\n");
                ok=DeleteDC(memory); wsprintfW(line,L"DeleteDC: %u\r\n",ok); record(line);
            } else record(L"CreateCompatibleDC falhou.\r\n");
            ok=ReleaseDC(NULL,screen); wsprintfW(line,L"ReleaseDC: %u\r\n",ok); record(line);
        } else record(L"GetDC falhou.\r\n");
    }
    if (bitmap) { ok=DeleteObject(bitmap); wsprintfW(line,L"DeleteObject: %u\r\n",ok); record(line); }
    record(L"[FIM]\r\n"); if (!CloseHandle(report)) failed=TRUE;
    MessageBoxW(NULL,failed?L"Erro ao gravar relatorio.":path,L"Axia painel",MB_OK);
    ExitProcess(failed?1:0);
}
