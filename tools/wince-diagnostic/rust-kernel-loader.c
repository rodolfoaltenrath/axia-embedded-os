/* Experimental CE process loader for the validated Axia kernel PIE probe. */
#define _WIN32_WCE 0x0600
#include <windows.h>
#include "kernel-probe-info.h"
typedef void (WINAPI *CacheRangeFn)(LPVOID,DWORD,DWORD);
typedef DWORD (*KernelFn)(BYTE *,DWORD);
static WCHAR path[64], line[192];
static WCHAR capture_path[64];
static HANDLE report;
static BOOL failed;
static DWORD offsets[64];
static BYTE row[960];
static struct { BITMAPINFOHEADER header; DWORD masks[3]; } info;
static void record(const WCHAR *s) {
    DWORD n, size=lstrlenW(s)*sizeof(WCHAR);
    if (!failed && (!WriteFile(report,s,size,&n,NULL)||n!=size||!FlushFileBuffers(report))) failed=TRUE;
}
static BOOL read_exact(HANDLE f,void *data,DWORD size) {
    DWORD n; return ReadFile(f,data,size,&n,NULL) && n==size;
}
static void capture_frame(const BYTE *pixels) {
    DWORD i,n,total=0;
    HANDLE out=INVALID_HANDLE_VALUE;
    for(i=0;i<1000;++i) {
        wsprintfW(capture_path,L"\\ResidentFlash\\AXKB%03u.BIN",i);
        out=CreateFileW(capture_path,GENERIC_WRITE,FILE_SHARE_READ,NULL,CREATE_NEW,FILE_ATTRIBUTE_NORMAL,NULL);
        if(out!=INVALID_HANDLE_VALUE || GetLastError()!=ERROR_FILE_EXISTS) break;
    }
    if(out==INVALID_HANDLE_VALUE) { wsprintfW(line,L"Captura: criacao falhou; erro %lu\r\n",GetLastError()); record(line); return; }
    while(total<261120) {
        DWORD amount=261120-total; if(amount>4096) amount=4096;
        if(!WriteFile(out,pixels+total,amount,&n,NULL) || n!=amount) break;
        total+=n;
    }
    { BOOL flushed=FlushFileBuffers(out),closed=CloseHandle(out);
      wsprintfW(line,L"Captura: %lu de 261120 bytes; flush %u; fechar %u\r\n",total,flushed,closed); record(line); }
    record(L"Arquivo: "); record(capture_path); record(L"\r\n");
}
void WinMainCRTStartup(void) {
    DWORD i,n,hdr[4],old,err,hash=2166136261UL,result,y,x;
    WORD bom=0xfeff;
    HANDLE file;
    BYTE *image=NULL, *pixels;
    HMODULE core;
    CacheRangeFn sync;
    HBITMAP bitmap=NULL;
    HDC screen, memory;
    HGDIOBJ previous;
    BOOL ok,valid=FALSE,drawn=FALSE;
    report=INVALID_HANDLE_VALUE;
    for(i=0;i<1000;++i) {
        wsprintfW(path,L"\\ResidentFlash\\AXDP%03u.TXT",i);
        report=CreateFileW(path,GENERIC_WRITE,FILE_SHARE_READ,NULL,CREATE_NEW,FILE_ATTRIBUTE_NORMAL,NULL);
        if(report!=INVALID_HANDLE_VALUE || GetLastError()!=ERROR_FILE_EXISTS) break;
    }
    if(report==INVALID_HANDLE_VALUE) { MessageBoxW(NULL,L"Nao foi possivel criar AXDPxxx.TXT.",L"Axia kernel",MB_OK); ExitProcess(1); }
    if(!WriteFile(report,&bom,sizeof(bom),&n,NULL)||n!=sizeof(bom)) failed=TRUE;
    record(L"Axia: prova do nucleo Rust em processo Windows CE; nao e boot.\r\n");
    file=CreateFileW(L"\\ResidentFlash\\AXKRN000.BIN",GENERIC_READ,FILE_SHARE_READ,NULL,OPEN_EXISTING,FILE_ATTRIBUTE_NORMAL,NULL);
    if(file==INVALID_HANDLE_VALUE) { wsprintfW(line,L"Abrir imagem falhou: %lu\r\n",GetLastError()); record(line); }
    else {
        if(read_exact(file,hdr,sizeof(hdr)) && hdr[0]==0x504b5841UL && hdr[1]==KERNEL_IMAGE_SIZE && hdr[2]==KERNEL_ENTRY && hdr[3]==KERNEL_RELOCS && hdr[3]<=64 && GetFileSize(file,NULL)==KERNEL_FILE_SIZE && read_exact(file,offsets,hdr[3]*4)) {
            image=(BYTE *)VirtualAlloc(NULL,hdr[1],MEM_COMMIT|MEM_RESERVE,PAGE_READWRITE);
            wsprintfW(line,L"Imagem: %lu bytes; entrada 0x%08lX; relocacoes %lu; alocada %u\r\n",hdr[1],hdr[2],hdr[3],image!=NULL); record(line);
            if(image && read_exact(file,image,hdr[1])) {
                for(i=0;i<hdr[1];++i) hash=(hash^image[i])*16777619UL;
                valid=hash==KERNEL_IMAGE_FNV;
                for(i=0;valid && i<hdr[3];++i) {
                    DWORD j,v;
                    if((offsets[i]&3) || offsets[i]>hdr[1]-4 || offsets[i]!=kernel_expected_relocs[i]) { valid=FALSE; break; }
                    v=*(DWORD *)(image+offsets[i]);
                    if(v>=hdr[1] || (DWORD)image > 0xffffffffUL-v) valid=FALSE;
                    for(j=0;j<i;++j) if(offsets[j]==offsets[i]) valid=FALSE;
                }
                wsprintfW(line,L"Imagem e relocacoes verificadas: %u; FNV 0x%08lX\r\n",valid,hash); record(line);
                if(valid) for(i=0;i<hdr[3];++i) *(DWORD *)(image+offsets[i])+=(DWORD)image;
            }
        } else record(L"Cabecalho ou tamanho invalido.\r\n");
        CloseHandle(file);
    }
    core=GetModuleHandleW(L"coredll.dll"); sync=core?(CacheRangeFn)GetProcAddressW(core,L"CacheRangeFlush"):NULL;
    if(valid && image && sync && !failed) {
        SetLastError(0); ok=VirtualProtect(image,hdr[1],PAGE_EXECUTE_READ,&old); err=GetLastError();
        wsprintfW(line,L"VirtualProtect: %u; erro %lu\r\n",ok,err); record(line);
        if(ok) {
            sync(image,hdr[1],0x003);
            info.header.biSize=sizeof(BITMAPINFOHEADER); info.header.biWidth=480; info.header.biHeight=272;
            info.header.biPlanes=1; info.header.biBitCount=16; info.header.biCompression=BI_BITFIELDS;
            info.masks[0]=0xf800; info.masks[1]=0x07e0; info.masks[2]=0x001f;
            pixels=NULL; bitmap=CreateDIBSection(NULL,(BITMAPINFO *)&info,DIB_RGB_COLORS,(void **)&pixels,NULL,0);
            wsprintfW(line,L"CreateDIBSection: %u; pixels %u\r\n",bitmap!=NULL,pixels!=NULL); record(line);
            if(bitmap && pixels && !failed) {
                record(L"Chamando nucleo Rust...\r\n");
                result=((KernelFn)(image+hdr[2]))(pixels,480u*272u*2u);
                wsprintfW(line,L"Retorno nucleo: 0x%08lX; esperado 0x41584B52\r\n",result); record(line);
                drawn=result==0x41584b52;
                if(drawn) {
                    record(L"Salvando pixels RGB565 top-down antes da apresentacao...\r\n");
                    capture_frame(pixels);
                    /* Kernel draws top-down; CE DIB uses bottom-up scanlines. */
                    for(y=0;y<136;++y) {
                        BYTE *a=pixels+y*960, *b=pixels+(271-y)*960;
                        for(x=0;x<960;++x) row[x]=a[x];
                        for(x=0;x<960;++x) a[x]=b[x];
                        for(x=0;x<960;++x) b[x]=row[x];
                    }
                }
            }
        }
    } else record(L"Execucao cancelada: imagem, cache ou relatorio indisponivel.\r\n");
    if(image) { ok=VirtualFree(image,0,MEM_RELEASE); wsprintfW(line,L"VirtualFree: %u\r\n",ok); record(line); }
    if(drawn) {
        screen=GetDC(NULL);
        if(screen) {
            memory=CreateCompatibleDC(screen);
            if(memory) {
                previous=SelectObject(memory,bitmap);
                if(previous && previous!=(HGDIOBJ)-1) {
                    SetLastError(0); ok=BitBlt(screen,0,0,480,272,memory,0,0,SRCCOPY); err=GetLastError();
                    wsprintfW(line,L"BitBlt: %u; erro %lu\r\n",ok,err); record(line);
                    if(ok) { record(L"Aguardando confirmacao visual...\r\n"); MessageBoxW(NULL,L"Confira o painel ao fundo e toque OK.",L"Axia kernel",MB_OK); record(L"Confirmacao recebida.\r\n"); }
                    SelectObject(memory,previous);
                } else record(L"SelectObject falhou.\r\n");
                ok=DeleteDC(memory); wsprintfW(line,L"DeleteDC: %u\r\n",ok); record(line);
            } else record(L"CreateCompatibleDC falhou.\r\n");
            ok=ReleaseDC(NULL,screen); wsprintfW(line,L"ReleaseDC: %u\r\n",ok); record(line);
        } else record(L"GetDC falhou.\r\n");
    }
    if(bitmap) { ok=DeleteObject(bitmap); wsprintfW(line,L"DeleteObject: %u\r\n",ok); record(line); }
    record(L"[FIM]\r\n"); if(!CloseHandle(report)) failed=TRUE;
    MessageBoxW(NULL,failed?L"Erro ao gravar relatorio.":path,L"Axia kernel",MB_OK);
    ExitProcess(failed?1:0);
}
