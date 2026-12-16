/* One Rust leaf function in private CE process memory; returns to CE. */
#define _WIN32_WCE 0x0600
#include <windows.h>
#include "rust-probe-bytes.h"
typedef void (WINAPI *CacheRangeFn)(LPVOID, DWORD, DWORD);
typedef DWORD (*ProbeFn)(DWORD);
static WCHAR path[64], line[160];
static HANDLE report;
static BOOL failed;
static void record(const WCHAR *s) {
    DWORD n, size=lstrlenW(s)*sizeof(WCHAR);
    if (!failed && (!WriteFile(report,s,size,&n,NULL) || n!=size || !FlushFileBuffers(report))) failed=TRUE;
}
void WinMainCRTStartup(void) {
    DWORD i,n,err,old=0,result;
    WORD bom=0xfeff;
    HMODULE core;
    CacheRangeFn sync;
    BYTE *memory;
    BOOL ok;
    report=INVALID_HANDLE_VALUE;
    for (i=0;i<1000;++i) {
        wsprintfW(path,L"\\ResidentFlash\\AXDP%03u.TXT",i);
        report=CreateFileW(path,GENERIC_WRITE,FILE_SHARE_READ,NULL,CREATE_NEW,FILE_ATTRIBUTE_NORMAL,NULL);
        if (report!=INVALID_HANDLE_VALUE || GetLastError()!=ERROR_FILE_EXISTS) break;
    }
    if (report==INVALID_HANDLE_VALUE) { MessageBoxW(NULL,L"Nao foi possivel criar AXDPxxx.TXT.",L"Axia Rust",MB_OK); ExitProcess(1); }
    if (!WriteFile(report,&bom,sizeof(bom),&n,NULL) || n!=sizeof(bom)) failed=TRUE;
    record(L"Axia: prova Rust em memoria de processo Windows CE; nao e boot.\r\n");
    core=GetModuleHandleW(L"coredll.dll");
    sync=core?(CacheRangeFn)GetProcAddressW(core,L"CacheRangeFlush"):NULL;
    wsprintfW(line,L"CacheRangeFlush disponivel: %u\r\n",sync!=NULL); record(line);
    memory=(BYTE *)VirtualAlloc(NULL,4096,MEM_COMMIT|MEM_RESERVE,PAGE_READWRITE);
    err=GetLastError();
    wsprintfW(line,L"VirtualAlloc: %u; erro %lu\r\n",memory!=NULL,err); record(line);
    if (memory) {
        for (i=0;i<sizeof(rust_probe);++i) memory[i]=rust_probe[i];
        SetLastError(0);
        ok=VirtualProtect(memory,4096,PAGE_EXECUTE_READ,&old);
        err=GetLastError();
        wsprintfW(line,L"VirtualProtect executavel: %u; erro %lu; protecao anterior 0x%08lX\r\n",ok,err,old); record(line);
        if (ok && sync && !failed) {
            record(L"Sincronizando caches de dados e instrucoes...\r\n");
            sync(memory,sizeof(rust_probe),0x003);
            record(L"Chamando funcao Rust com 0x12345678...\r\n");
            result=((ProbeFn)memory)(0x12345678);
            wsprintfW(line,L"Retorno 1: 0x%08lX; esperado 0x%08lX\r\n",result,0xe390f8cbUL); record(line);
            record(L"Chamando funcao Rust com 0...\r\n");
            result=((ProbeFn)memory)(0);
            wsprintfW(line,L"Retorno 2: 0x%08lX; esperado 0xA51A37C9\r\n",result); record(line);
        } else record(L"Execucao cancelada: protecao, cache ou relatorio indisponivel.\r\n");
        SetLastError(0); ok=VirtualFree(memory,0,MEM_RELEASE); err=GetLastError();
        wsprintfW(line,L"VirtualFree: %u; erro %lu\r\n",ok,err); record(line);
    }
    record(L"[FIM]\r\n"); if (!CloseHandle(report)) failed=TRUE;
    MessageBoxW(NULL,failed?L"Erro ao gravar relatorio.":path,L"Axia Rust",MB_OK);
    ExitProcess(failed?1:0);
}
