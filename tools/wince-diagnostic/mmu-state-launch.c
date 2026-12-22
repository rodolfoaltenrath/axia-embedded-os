/* Creates a temporary CE driver registration and records each stage. */
#define _WIN32_WCE 0x0600
#include <windows.h>
static HANDLE report;
static WCHAR path[64],line[200];
static BOOL failed;
static DEVMGR_DEVICE_INFORMATION info;
static const WCHAR key_path[]=L"Drivers\\AxiaRustProbeOnce";
static const WCHAR dll_path[]=L"\\ResidentFlash\\AXQRU016.DLL";
static const WCHAR prefix[]=L"AXQ";
static void record(const WCHAR *s) {
    DWORD n,size=lstrlenW(s)*sizeof(WCHAR);
    if(!failed && (!WriteFile(report,s,size,&n,NULL)||n!=size||!FlushFileBuffers(report))) failed=TRUE;
}
void WinMainCRTStartup(void) {
    DWORD i,n,err=0,count=0,disposition,index=9,flags=0,result;
    WORD bom=0xfeff;
    BOOL occupied=FALSE,complete=FALSE,unloaded=TRUE;
    LONG status;
    HKEY key;
    HANDLE search,driver=NULL,device;
    report=INVALID_HANDLE_VALUE;
    for(i=0;i<1000;++i) {
        wsprintfW(path,L"\\ResidentFlash\\AXDP%03u.TXT",i);
        report=CreateFileW(path,GENERIC_WRITE,FILE_SHARE_READ,NULL,CREATE_NEW,FILE_ATTRIBUTE_NORMAL,NULL);
        if(report!=INVALID_HANDLE_VALUE || GetLastError()!=ERROR_FILE_EXISTS) break;
    }
    if(report==INVALID_HANDLE_VALUE) { MessageBoxW(NULL,L"Nao foi possivel criar relatorio.",L"Axia MMU state",MB_OK); ExitProcess(1); }
    if(!WriteFile(report,&bom,sizeof(bom),&n,NULL)||n!=sizeof(bom)) failed=TRUE;
    record(L"Axia: estado da MMU por Rust, retorna ao Windows CE; nao e boot.\r\nLeituras sequenciais, nao atomicas; nao interpreta memoria fisica.\r\nVerificando AXQ9...\r\n");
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
            static const WCHAR *labels[]={L"CPSR",L"SCTLR",L"TTBCR",L"TTBR0",L"TTBR1",L"DACR",L"FCSEIDR",L"CONTEXTIDR"};
            DWORD pass;
            for(pass=0;pass<2 && !failed;++pass) {
                wsprintfW(line,L"Amostra sequencial %lu: diferencas podem refletir troca de contexto.\r\n",pass+1); record(line);
                for(i=0;i<8 && !failed;++i) {
                    wsprintfW(line,L"Consultando %s...\r\n",labels[i]); record(line);
                    if(failed) break;
                    SetLastError(0); result=SetFilePointer(device,(LONG)(i+1),NULL,FILE_BEGIN); err=GetLastError();
                    wsprintfW(line,L"%s: 0x%08lX; erro %lu%s\r\n",labels[i],result,err,
                        result==0xffffffffUL?L"; retorno ambiguo":L""); record(line);
                    if(err!=0 || result==0xffffffffUL) { record(L"Leitura incerta; encerrando consulta.\r\n"); break; }
                }
                if(i<8) break;
            }
        } else record(L"Consulta cancelada: modo nao confirmado.\r\n");
        CloseHandle(device);
    }
cleanup:
    if(driver) { record(L"Desativando driver...\r\n"); unloaded=DeactivateDevice(driver); wsprintfW(line,L"DeactivateDevice: %u; erro %lu\r\n",unloaded,unloaded?0:GetLastError()); record(line); }
    if(unloaded) { status=RegDeleteKeyW(HKEY_LOCAL_MACHINE,key_path); wsprintfW(line,L"Remocao da chave: %ld\r\n",status); record(line); }
    else record(L"Chave mantida porque driver nao foi desativado.\r\n");
finish:
    record(L"[FIM]\r\n"); if(!CloseHandle(report)) failed=TRUE;
    MessageBoxW(NULL,failed?L"Erro ao gravar relatorio.":path,L"Axia MMU state",MB_OK);
    ExitProcess(failed?1:0);
}
