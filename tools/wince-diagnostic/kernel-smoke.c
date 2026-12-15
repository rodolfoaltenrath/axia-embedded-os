/* One-shot driver registration and open, with progress flushed before calls. */
#define _WIN32_WCE 0x0600
#include <windows.h>

static HANDLE report;
static WCHAR line[200];
static DEVMGR_DEVICE_INFORMATION info;
static BYTE dump_buffer[4096];
static void log_line(const WCHAR *s)
{
    DWORD n;
    WriteFile(report, s, lstrlenW(s) * sizeof(WCHAR), &n, NULL);
    FlushFileBuffers(report);
}
void WinMainCRTStartup(void)
{
    HANDLE search, driver, device;
    HMODULE module;
    HKEY key;
    LONG status;
    DWORD disposition, index = 9, flags = 0;
    static const WCHAR key_path[] = L"Drivers\\AxiaProbeOnce";
    static const WCHAR dll_path[] = L"\\ResidentFlash\\AXQTEST.DLL";
    static const WCHAR prefix[] = L"AXQ";
    DWORD n, err = 0, count;
    BOOL occupied = FALSE, complete = FALSE;
    WORD bom = 0xfeff;
    report = CreateFileW(L"\\ResidentFlash\\AXIAKR15.TXT", GENERIC_WRITE,
                         FILE_SHARE_READ, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    if (report == INVALID_HANDLE_VALUE) {
        MessageBoxW(NULL, L"Nao foi criado AXIAKR15.TXT; verifique se ja existe.", L"Axia driver", MB_OK);
        ExitProcess(1);
    }
    WriteFile(report, &bom, sizeof(bom), &n, NULL);
    log_line(L"Axia: teste de driver e leitura do identificador ARM MIDR; sem varredura de memoria.\r\nVerificando AXQ9...\r\n");
    info.dwSize = sizeof(info);
    search = FindFirstDevice(DeviceSearchByLegacyName, L"*", &info);
    count = 0;
    if (search != INVALID_HANDLE_VALUE) {
        do {
            info.szLegacyName[5] = 0;
            if (lstrcmpiW(info.szLegacyName, L"AXQ9:") == 0) occupied = TRUE;
            count++;
            if (count >= 256) break;
            info.dwSize = sizeof(info);
            if (!FindNextDevice(search, &info)) {
                err = GetLastError();
                complete = err == ERROR_NO_MORE_ITEMS || err == ERROR_NO_MORE_FILES;
                break;
            }
        } while (TRUE);
        FindClose(search);
    } else err = GetLastError();
    if (occupied || !complete) {
        wsprintfW(line, L"Busca de AXQ9 inconclusiva ou ocupado: itens %lu, erro %lu. Cancelado.\r\n", count, err);
        log_line(line); CloseHandle(report);
        MessageBoxW(NULL, L"Teste cancelado; consulte AXIAKR15.TXT.", L"Axia driver", MB_OK);
        ExitProcess(1);
    }
    wsprintfW(line, L"AXQ9 ausente entre %lu dispositivos. Testando DLL em modo usuario...\r\n", count);
    log_line(line);
    module = LoadLibraryW(L"\\ResidentFlash\\AXQTEST.DLL");
    if (!module) {
        err = GetLastError();
        wsprintfW(line, L"LoadLibrary falhou: %lu. Registro cancelado.\r\n", err);
        log_line(line); CloseHandle(report);
        MessageBoxW(NULL, L"Teste terminou; consulte AXIAKR15.TXT.", L"Axia driver", MB_OK);
        ExitProcess(1);
    }
    wsprintfW(line, L"LoadLibrary funcionou. AXQ_Init: %s; AXQ_Open: %s.\r\n",
              GetProcAddressW(module, L"AXQ_Init") ? L"encontrado" : L"ausente",
              GetProcAddressW(module, L"AXQ_Open") ? L"encontrado" : L"ausente");
    log_line(line);
    if (FreeLibrary(module)) log_line(L"FreeLibrary funcionou. Registrando driver...\r\n");
    else {
        err = GetLastError(); wsprintfW(line, L"FreeLibrary falhou: %lu. Registro cancelado.\r\n", err);
        log_line(line); CloseHandle(report); ExitProcess(1);
    }
    log_line(L"Criando chave temporaria fora de BuiltIn...\r\n");
    status = RegCreateKeyExW(HKEY_LOCAL_MACHINE, key_path, 0, NULL, 0, KEY_ALL_ACCESS,
                             NULL, &key, &disposition);
    if (status != ERROR_SUCCESS || disposition != REG_CREATED_NEW_KEY) {
        if (status == ERROR_SUCCESS) RegCloseKey(key);
        wsprintfW(line, L"Chave nao criada ou ja existente: resultado %ld. Cancelado.\r\n", status);
        log_line(line); CloseHandle(report);
        MessageBoxW(NULL, L"Teste cancelado; consulte AXIAKR15.TXT.", L"Axia driver", MB_OK);
        ExitProcess(1);
    }
    status = RegSetValueExW(key, L"Dll", 0, REG_SZ, (const BYTE *)dll_path, sizeof(dll_path));
    if (status == ERROR_SUCCESS) status = RegSetValueExW(key, L"Prefix", 0, REG_SZ, (const BYTE *)prefix, sizeof(prefix));
    if (status == ERROR_SUCCESS) status = RegSetValueExW(key, L"Index", 0, REG_DWORD, (const BYTE *)&index, sizeof(index));
    if (status == ERROR_SUCCESS) status = RegSetValueExW(key, L"Flags", 0, REG_DWORD, (const BYTE *)&flags, sizeof(flags));
    RegCloseKey(key);
    if (status != ERROR_SUCCESS) {
        wsprintfW(line, L"Configuracao falhou: %ld. Removendo chave.\r\n", status); log_line(line);
        status = RegDeleteKeyW(HKEY_LOCAL_MACHINE, key_path);
        wsprintfW(line, L"Remocao da chave: %ld\r\n", status); log_line(line);
        CloseHandle(report); MessageBoxW(NULL, L"Consulte AXIAKR15.TXT.", L"Axia driver", MB_OK); ExitProcess(1);
    }
    log_line(L"Chamando ActivateDeviceEx...\r\n");
    driver = ActivateDeviceEx(key_path, NULL, 0, NULL);
    if (!driver || driver == INVALID_HANDLE_VALUE) {
        err = GetLastError();
        wsprintfW(line, L"ActivateDeviceEx falhou: %lu\r\n", err); log_line(line);
        status = RegDeleteKeyW(HKEY_LOCAL_MACHINE, key_path);
        wsprintfW(line, L"Remocao da chave: %ld\r\n", status); log_line(line);
        CloseHandle(report); MessageBoxW(NULL, L"Consulte AXIAKR15.TXT.", L"Axia driver", MB_OK); ExitProcess(1);
    }
    log_line(L"Registro retornou sucesso. Abrindo AXQ9...\r\n");
    device = CreateFileW(L"AXQ9:", GENERIC_READ, 0, NULL, OPEN_EXISTING, 0, NULL);
    if (device == INVALID_HANDLE_VALUE) {
        err = GetLastError(); wsprintfW(line, L"Abertura falhou: %lu\r\n", err); log_line(line);
    } else {
        DWORD result;
        log_line(L"Abertura do driver funcionou. Consultando modo da chamada Seek...\r\n");
        SetLastError(0);
        result = SetFilePointer(device, 0, NULL, FILE_BEGIN);
        err = GetLastError();
        if ((result & 0xffffffe0) == 0x41580000)
            wsprintfW(line, L"Seek retornou marcador 0x%08lX; modo ARM 0x%02lX\r\n", result, result & 0x1f);
        else
            wsprintfW(line, L"Seek retornou 0x%08lX; erro %lu; marcador ausente\r\n", result, err);
        log_line(line);
        if ((result & 0xffffffe0) == 0x41580000 && (result & 0x1f) != 0x10) {
            log_line(L"Consultando registrador ARM MIDR via driver...\r\n");
            SetLastError(0);
            result = SetFilePointer(device, 1, NULL, FILE_BEGIN);
            err = GetLastError();
            wsprintfW(line, L"MIDR bruto: 0x%08lX; erro %lu\r\n", result, err);
            log_line(line);
            log_line(L"Consultando parametros opcionais do bootloader via kernel...\r\n");
            result = SetFilePointer(device, 2, NULL, FILE_BEGIN);
            if ((result & 0xfffffffe) == 0x41590000) {
                DWORD kernel_error = SetFilePointer(device, 3, NULL, FILE_BEGIN);
                DWORD returned = SetFilePointer(device, 4, NULL, FILE_BEGIN);
                wsprintfW(line, L"Consulta boot: sucesso %lu, erro %lu, bytes %lu\r\n", result & 1, kernel_error, returned);
                log_line(line);
                if ((result & 1) && returned >= 12) {
                    DWORD address = SetFilePointer(device, 5, NULL, FILE_BEGIN);
                    DWORD size = SetFilePointer(device, 6, NULL, FILE_BEGIN);
                    DWORD offset = SetFilePointer(device, 7, NULL, FILE_BEGIN);
                    wsprintfW(line, L"Boot: endereco 0x%08lX, tamanho %lu, deslocamento 0x%08lX\r\n", address, size, offset);
                    log_line(line);
                }
            } else {
                wsprintfW(line, L"Consulta boot: marcador ausente 0x%08lX\r\n", result); log_line(line);
            }
            log_line(L"Consultando referencia a cadeia ROM; sem acessar seu conteudo...\r\n");
            SetLastError(0);
            result = SetFilePointer(device, 8, NULL, FILE_BEGIN);
            err = GetLastError();
            wsprintfW(line, L"Cadeia ROM: retorno 0x%08lX; erro %lu\r\n", result, err);
            log_line(line);
            if (result && result != (DWORD)-1) {
                DWORD stage, bytes, query_error, state;
                log_line(L"Consultando pagina e lendo os dois campos do primeiro no da cadeia...\r\n");
                stage = SetFilePointer(device, 9, NULL, FILE_BEGIN);
                bytes = SetFilePointer(device, 10, NULL, FILE_BEGIN);
                query_error = SetFilePointer(device, 11, NULL, FILE_BEGIN);
                state = SetFilePointer(device, 12, NULL, FILE_BEGIN);
                wsprintfW(line, L"Cadeia: etapa 0x%08lX, VirtualQuery bytes %lu erro %lu estado 0x%08lX\r\n", stage, bytes, query_error, state);
                log_line(line);
                if (stage == 0x415a0003) {
                    DWORD next = SetFilePointer(device, 13, NULL, FILE_BEGIN);
                    DWORD toc = SetFilePointer(device, 14, NULL, FILE_BEGIN);
                    wsprintfW(line, L"Primeiro no: proximo 0x%08lX, TOC 0x%08lX\r\n", next, toc);
                    log_line(line);
                    log_line(L"Lendo 84 bytes fixos do cabecalho de ROM apontado pelo no...\r\n");
                    stage = SetFilePointer(device, 20, NULL, FILE_BEGIN);
                    wsprintfW(line, L"ROMHDR etapa 0x%08lX\r\n", stage); log_line(line);
                    if (stage == 0x415b0001) {
                        DWORD index, word, count = 0, file_count = 0;
                        for (index = 0; index < 21; ++index) {
                            word = SetFilePointer(device, 21 + index, NULL, FILE_BEGIN);
                            if (index == 4) count = word;
                            if (index == 12) file_count = word;
                            wsprintfW(line, L"ROMHDR [%02lu] = 0x%08lX\r\n", index, word);
                            log_line(line);
                        }
                        if (count <= 128) {
                            log_line(L"Consultando tabela de modulos ROM...\r\n");
                            for (index = 0; index < count; ++index) {
                                DWORD field, words[8], chunk;
                                WCHAR name[65];
                                log_line(L"Consultando proximo modulo...\r\n");
                                stage = SetFilePointer(device, 100 + index, NULL, FILE_BEGIN);
                                if (stage != 0x415c0001) {
                                    wsprintfW(line, L"Modulo %lu: etapa 0x%08lX\r\n", index, stage); log_line(line); break;
                                }
                                for (field = 0; field < 8; ++field) words[field] = SetFilePointer(device, 300 + field, NULL, FILE_BEGIN);
                                for (field = 0; field < 16; ++field) {
                                    DWORD j;
                                    chunk = SetFilePointer(device, 308 + field, NULL, FILE_BEGIN);
                                    for (j = 0; j < 4; ++j) {
                                        BYTE ch = (BYTE)(chunk >> (j * 8));
                                        name[field * 4 + j] = ch >= 32 && ch < 127 ? ch : (ch ? L'?' : 0);
                                    }
                                }
                                name[64] = 0;
                                wsprintfW(line, L"Modulo %lu: %s; tamanho %lu; nome 0x%08lX; E32 0x%08lX; O32 0x%08lX; carga 0x%08lX\r\n",
                                          index, name[0] ? name : L"(indisponivel)", words[3], words[4], words[5], words[6], words[7]);
                                log_line(line);
                            }
                        } else log_line(L"Contagem de modulos invalida; lista cancelada.\r\n");
                        if (file_count <= 128) {
                            log_line(L"Consultando tabela de arquivos ROM...\r\n");
                            for (index = 0; index < file_count; ++index) {
                                DWORD field, words[7], chunk;
                                WCHAR name[65];
                                log_line(L"Consultando proximo arquivo...\r\n");
                                stage = SetFilePointer(device, 500 + index, NULL, FILE_BEGIN);
                                if (stage != 0x415c0001) {
                                    wsprintfW(line, L"Arquivo %lu: etapa 0x%08lX\r\n", index, stage); log_line(line); break;
                                }
                                for (field = 0; field < 7; ++field) words[field] = SetFilePointer(device, 300 + field, NULL, FILE_BEGIN);
                                for (field = 0; field < 16; ++field) {
                                    DWORD j;
                                    chunk = SetFilePointer(device, 308 + field, NULL, FILE_BEGIN);
                                    for (j = 0; j < 4; ++j) {
                                        BYTE ch = (BYTE)(chunk >> (j * 8));
                                        name[field * 4 + j] = ch >= 32 && ch < 127 ? ch : (ch ? L'?' : 0);
                                    }
                                }
                                name[64] = 0;
                                wsprintfW(line, L"Arquivo %lu: %s; tamanho %lu; comprimido %lu; nome 0x%08lX; carga 0x%08lX\r\n",
                                          index, name[0] ? name : L"(indisponivel)", words[3], words[4], words[5], words[6]);
                                log_line(line);
                            }
                        } else log_line(L"Contagem de arquivos invalida; lista cancelada.\r\n");
                        {
                            HANDLE dump;
                            DWORD got, written, total = 0;
                            BOOL complete = FALSE;
                            log_line(L"Preparando copia da regiao XIP carregada; nao inclui necessariamente bootloader...\r\n");
                            dump = CreateFileW(L"\\ResidentFlash\\AXIAXIP.BIN", GENERIC_WRITE, FILE_SHARE_READ,
                                               NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
                            if (dump == INVALID_HANDLE_VALUE) {
                                err = GetLastError(); wsprintfW(line, L"Copia nao criada: erro %lu\r\n", err); log_line(line);
                            } else {
                                stage = SetFilePointer(device, 42, NULL, FILE_BEGIN);
                                if (stage == 0x415d0001) {
                                    log_line(L"Iniciando leitura da imagem carregada em blocos de 4096 bytes...\r\n");
                                    for (;;) {
                                        got = 0;
                                        if (!ReadFile(device, dump_buffer, sizeof(dump_buffer), &got, NULL)) {
                                            err = GetLastError(); wsprintfW(line, L"Leitura falhou apos %lu bytes: erro %lu\r\n", total, err); log_line(line); break;
                                        }
                                        if (!got) { complete = TRUE; break; }
                                        if (!WriteFile(dump, dump_buffer, got, &written, NULL) || written != got) {
                                            err = GetLastError(); wsprintfW(line, L"Gravacao falhou apos %lu bytes: erro %lu\r\n", total, err); log_line(line); break;
                                        }
                                        total += got;
                                        if ((total & 0xffff) == 0) {
                                            FlushFileBuffers(dump);
                                            wsprintfW(line, L"Copia: %lu bytes\r\n", total); log_line(line);
                                        }
                                    }
                                } else { wsprintfW(line, L"Preparacao da copia falhou: 0x%08lX\r\n", stage); log_line(line); }
                                FlushFileBuffers(dump); CloseHandle(dump);
                                wsprintfW(line, L"Copia finalizada: %s; %lu bytes\r\n", complete ? L"sim" : L"nao", total); log_line(line);
                            }
                        }
                    }
                }
            }
        } else log_line(L"Consulta MIDR cancelada: modo nao confirmado.\r\n");
        CloseHandle(device);
    }
    log_line(L"Removendo registro temporario...\r\n");
    if (DeactivateDevice(driver)) log_line(L"DeactivateDevice funcionou.\r\n");
    else { err = GetLastError(); wsprintfW(line, L"DeactivateDevice falhou: %lu\r\n", err); log_line(line); }
    status = RegDeleteKeyW(HKEY_LOCAL_MACHINE, key_path);
    wsprintfW(line, L"Remocao da chave: %ld\r\n", status); log_line(line);
    CloseHandle(report);
    MessageBoxW(NULL, L"Teste terminou; relatorio AXIAKR15.TXT criado.", L"Axia driver", MB_OK);
    ExitProcess(0);
}
