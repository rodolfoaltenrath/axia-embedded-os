/* Creates a temporary CE driver registration and records each stage. */
#define _WIN32_WCE 0x0600
#include <windows.h>
static HANDLE report;
static WCHAR path[64],line[200];
static WCHAR capture_path[64];
static BYTE capture_buffer[4096];
static BOOL failed;
static DEVMGR_DEVICE_INFORMATION info;
static const WCHAR key_path[]=L"Drivers\\AxiaRustProbeOnce";
static const WCHAR dll_path[]=L"\\ResidentFlash\\AXQRU015.DLL";
static const WCHAR prefix[]=L"AXQ";
static void record(const WCHAR *s) {
    DWORD n,size=lstrlenW(s)*sizeof(WCHAR);
    if(!failed && (!WriteFile(report,s,size,&n,NULL)||n!=size||!FlushFileBuffers(report))) failed=TRUE;
}
static void capture_frame(HANDLE device) {
    DWORD i,got,written,total=0;
    BOOL complete=FALSE,flushed,closed;
    HANDLE output=INVALID_HANDLE_VALUE;
    for(i=0;i<1000;++i) {
        wsprintfW(capture_path,L"\\ResidentFlash\\AXKC%03u.BIN",i);
        output=CreateFileW(capture_path,GENERIC_WRITE,FILE_SHARE_READ,NULL,CREATE_NEW,FILE_ATTRIBUTE_NORMAL,NULL);
        if(output!=INVALID_HANDLE_VALUE || GetLastError()!=ERROR_FILE_EXISTS) break;
    }
    if(output==INVALID_HANDLE_VALUE) { wsprintfW(line,L"Captura nao criada: erro %lu\r\n",GetLastError()); record(line); return; }
    record(L"Lendo pixels gerados em modo privilegiado...\r\n");
    while(total<261120) {
        DWORD amount=261120-total; if(amount>sizeof(capture_buffer)) amount=sizeof(capture_buffer);
        got=written=0;
        if(!ReadFile(device,capture_buffer,amount,&got,NULL) || got!=amount) break;
        if(!WriteFile(output,capture_buffer,got,&written,NULL) || written!=got) break;
        total+=got;
    }
    complete=total==261120;
    flushed=FlushFileBuffers(output); closed=CloseHandle(output);
    wsprintfW(line,L"Captura: %lu de 261120; completa %u; flush %u; fechar %u\r\n",total,complete,flushed,closed); record(line);
    record(L"Arquivo: "); record(capture_path); record(L"\r\n");
}
void WinMainCRTStartup(void) {
    DWORD i,n,err=0,count=0,disposition,index=9,flags=0,result;
    WORD bom=0xfeff;
    BOOL occupied=FALSE,complete=FALSE,unloaded=TRUE,rust_ok=FALSE;
    LONG status;
    HKEY key;
    HANDLE search,driver=NULL,device;
    report=INVALID_HANDLE_VALUE;
    for(i=0;i<1000;++i) {
        wsprintfW(path,L"\\ResidentFlash\\AXDP%03u.TXT",i);
        report=CreateFileW(path,GENERIC_WRITE,FILE_SHARE_READ,NULL,CREATE_NEW,FILE_ATTRIBUTE_NORMAL,NULL);
        if(report!=INVALID_HANDLE_VALUE || GetLastError()!=ERROR_FILE_EXISTS) break;
    }
    if(report==INVALID_HANDLE_VALUE) { MessageBoxW(NULL,L"Nao foi possivel criar relatorio.",L"Axia Rust kernel",MB_OK); ExitProcess(1); }
    if(!WriteFile(report,&bom,sizeof(bom),&n,NULL)||n!=sizeof(bom)) failed=TRUE;
    record(L"Axia: Rust em modo privilegiado, retorna ao Windows CE; nao e boot.\r\nVerificando AXQ9...\r\n");
    info.dwSize=sizeof(info);
    search=FindFirstDevice(DeviceSearchByLegacyName,L"*",&info);
    if(search!=INVALID_HANDLE_VALUE) {
        do {
            info.szLegacyName[5]=0;
            if(lstrcmpiW(info.szLegacyName,L"AXQ9:")==0) occupied=TRUE;
            ++count;
            if(count>=256) break;
            info.dwSize=sizeof(info);
            if(!FindNextDevice(search,&info)) { err=GetLastError(); complete=err==ERROR_NO_MORE_ITEMS || err==ERROR_NO_MORE_FILES; break; }
        } while(TRUE);
        FindClose(search);
    } else err=GetLastError();
    wsprintfW(line,L"Busca: %lu itens; completo %u; ocupado %u; erro %lu\r\n",count,complete,occupied,err); record(line);
    if(!complete || occupied || failed) goto finish;
    record(L"Criando chave temporaria...\r\n");
    status=RegCreateKeyExW(HKEY_LOCAL_MACHINE,key_path,0,NULL,0,KEY_ALL_ACCESS,NULL,&key,&disposition);
    if(status!=ERROR_SUCCESS || disposition!=REG_CREATED_NEW_KEY) {
        if(status==ERROR_SUCCESS) RegCloseKey(key);
        wsprintfW(line,L"Chave nao criada ou ja existente: %ld\r\n",status); record(line); goto finish;
    }
    status=RegSetValueExW(key,L"Dll",0,REG_SZ,(const BYTE *)dll_path,sizeof(dll_path));
    if(status==ERROR_SUCCESS) status=RegSetValueExW(key,L"Prefix",0,REG_SZ,(const BYTE *)prefix,sizeof(prefix));
    if(status==ERROR_SUCCESS) status=RegSetValueExW(key,L"Index",0,REG_DWORD,(const BYTE *)&index,sizeof(index));
    if(status==ERROR_SUCCESS) status=RegSetValueExW(key,L"Flags",0,REG_DWORD,(const BYTE *)&flags,sizeof(flags));
    RegCloseKey(key);
    if(status!=ERROR_SUCCESS || failed) { wsprintfW(line,L"Config falhou: %ld\r\n",status); record(line); goto cleanup; }
    record(L"Ativando driver...\r\n");
    driver=ActivateDeviceEx(key_path,NULL,0,NULL);
    if(!driver || driver==INVALID_HANDLE_VALUE) { wsprintfW(line,L"ActivateDeviceEx falhou: %lu\r\n",GetLastError()); record(line); driver=NULL; goto cleanup; }
    record(L"Driver ativo; abrindo AXQ9...\r\n");
    device=CreateFileW(L"AXQ9:",GENERIC_READ,0,NULL,OPEN_EXISTING,0,NULL);
    if(device==INVALID_HANDLE_VALUE) { wsprintfW(line,L"Abertura falhou: %lu\r\n",GetLastError()); record(line); }
    else {
        SetLastError(0); result=SetFilePointer(device,0,NULL,FILE_BEGIN); err=GetLastError();
        wsprintfW(line,L"Modo da chamada: 0x%08lX; erro %lu\r\n",result,err); record(line);
        if((result&0xffffffe0)==0x41580000 && (result&31)!=16 && !failed) {
            record(L"Chamando Rust privilegiado com 0x12345678...\r\n");
            SetLastError(0); result=SetFilePointer(device,1,NULL,FILE_BEGIN); err=GetLastError();
            wsprintfW(line,L"Retorno 1: 0x%08lX; esperado 0xE390F8CB; erro %lu\r\n",result,err); record(line);
            rust_ok=result==0xE390F8CB && err==0;
            record(L"Chamando Rust privilegiado com 0...\r\n");
            SetLastError(0); result=SetFilePointer(device,2,NULL,FILE_BEGIN); err=GetLastError();
            wsprintfW(line,L"Retorno 2: 0x%08lX; esperado 0xA51A37C9; erro %lu\r\n",result,err); record(line);
            if(rust_ok && result==0xA51A37C9 && err==0 && !failed) {
                static const WCHAR *labels[]={L"CPSR",L"SCTLR",L"TTBCR",L"TTBR0",L"VBAR"};
                for(i=0;i<5;++i) {
                    record(L"Consultando registrador por Rust...\r\n");
                    SetLastError(0); result=SetFilePointer(device,(LONG)(i+3),NULL,FILE_BEGIN); err=GetLastError();
                    wsprintfW(line,L"%s: 0x%08lX; erro %lu\r\n",labels[i],result,err); record(line);
                    if(failed) break;
                }
                if(!failed) {
                    record(L"Chamando Rust em pilha temporaria do driver...\r\n");
                    SetLastError(0); result=SetFilePointer(device,8,NULL,FILE_BEGIN); err=GetLastError();
                    wsprintfW(line,L"Pilha: 0x%08lX; esperado 0x41530007; erro %lu\r\n",result,err); record(line);
                    if(result==0x41530007 && err==0 && !failed) {
                        record(L"Chamando nucleo Rust privilegiado com pilha propria...\r\n");
                        SetLastError(0); result=SetFilePointer(device,9,NULL,FILE_BEGIN); err=GetLastError();
                        wsprintfW(line,L"Nucleo privilegiado: 0x%08lX; esperado 0x4154001F; erro %lu\r\n",result,err); record(line);
                        if(result==0x4154001F && err==0 && !failed) capture_frame(device);
                    }
                }
            }
        } else record(L"Chamada Rust cancelada: modo nao confirmado.\r\n");
        CloseHandle(device);
    }
cleanup:
    if(driver) { record(L"Desativando driver...\r\n"); unloaded=DeactivateDevice(driver); wsprintfW(line,L"DeactivateDevice: %u; erro %lu\r\n",unloaded,unloaded?0:GetLastError()); record(line); }
    if(unloaded) { status=RegDeleteKeyW(HKEY_LOCAL_MACHINE,key_path); wsprintfW(line,L"Remocao da chave: %ld\r\n",status); record(line); }
    else record(L"Chave mantida porque driver nao foi desativado.\r\n");
finish:
    record(L"[FIM]\r\n"); if(!CloseHandle(report)) failed=TRUE;
    MessageBoxW(NULL,failed?L"Erro ao gravar relatorio.":path,L"Axia Rust kernel",MB_OK);
    ExitProcess(failed?1:0);
}
