/* Windows CE inventory: only report file is written; no device is opened. */
#define _WIN32_WCE 0x0600
#include <windows.h>
#include <winioctl.h>

#define AXIA_CPU CTL_CODE(FILE_DEVICE_HAL, 25, METHOD_BUFFERED, FILE_ANY_ACCESS)
#define AXIA_BOOT CTL_CODE(FILE_DEVICE_HAL, 57, METHOD_BUFFERED, FILE_ANY_ACCESS)
#define MAX_DEVICES 256

typedef struct {
    WORD version; WCHAR core[40]; WORD core_revision; WCHAR name[40];
    WORD processor_revision; WCHAR catalog[100]; WCHAR vendor[100];
    DWORD instruction_set; DWORD clock_speed;
} ProcessorInfo;
typedef struct { DWORD address, size, offset; } BootInfo;
typedef HANDLE (WINAPI *FindFirstFn)(DeviceSearchType, LPCVOID, PDEVMGR_DEVICE_INFORMATION);
typedef BOOL (WINAPI *FindNextFn)(HANDLE, PDEVMGR_DEVICE_INFORMATION);
extern BOOL WINAPI KernelIoControl(DWORD, LPVOID, DWORD, LPVOID, DWORD, LPDWORD);

static HANDLE report;
static BOOL write_failed;
static WCHAR line[1200];
static WCHAR report_path[64];
static WCHAR value[256];
static DEVMGR_DEVICE_INFORMATION device;
static WIN32_FIND_DATAW root_entry;
static ProcessorInfo processor;
static BootInfo boot;

/* UTF-16LE with BOM for Windows CE Notepad. Each record is flushed so that
 * earlier observations can survive a later unsupported or crashing query. */
static void record(const WCHAR *text)
{
    DWORD bytes = (DWORD)lstrlenW(text) * sizeof(WCHAR), done = 0;
    if (write_failed) return;
    if (!WriteFile(report, text, bytes, &done, NULL) || done != bytes ||
        !FlushFileBuffers(report)) write_failed = TRUE;
}

static void registry_dll(const WCHAR *path)
{
    HKEY key;
    DWORD type = 0, bytes = sizeof(value);
    LONG result = RegOpenKeyExW(HKEY_LOCAL_MACHINE, path, 0, KEY_READ, &key);
    if (result == ERROR_SUCCESS) {
        value[0] = 0;
        result = RegQueryValueExW(key, L"Dll", NULL, &type, (BYTE *)value, &bytes);
        RegCloseKey(key);
        value[255] = 0;
        if (result == ERROR_SUCCESS && type == REG_SZ) {
            wsprintfW(line, L"  Dll: %s\r\n", value);
            record(line);
            return;
        }
    }
    wsprintfW(line, L"  Dll indisponivel: %ld, tipo %lu\r\n", result, type);
    record(line);
}

static void system_info(void)
{
    OSVERSIONINFO version;
    SYSTEM_INFO system;
    MEMORYSTATUS memory;
    BOOL ok;
    DWORD returned = 0;
    record(L"\r\n[Sistema]\r\n");
    version.dwOSVersionInfoSize = sizeof(version);
    ok = GetVersionExW(&version);
    if (ok) {
        wsprintfW(line, L"Windows CE: %lu.%lu build %lu plataforma %lu\r\n",
                  version.dwMajorVersion, version.dwMinorVersion,
                  version.dwBuildNumber, version.dwPlatformId);
    } else wsprintfW(line, L"GetVersionEx erro %lu\r\n", GetLastError());
    record(line);
    value[0] = 0;
    ok = SystemParametersInfoW(SPI_GETOEMINFO, 256, value, 0);
    value[255] = 0;
    wsprintfW(line, L"OEM: %s\r\n", ok && value[0] ? value : L"indisponivel");
    record(line);
    value[0] = 0;
    ok = SystemParametersInfoW(SPI_GETPLATFORMTYPE, 256, value, 0);
    value[255] = 0;
    wsprintfW(line, L"Plataforma: %s\r\n", ok && value[0] ? value : L"indisponivel");
    record(line);
    GetSystemInfo(&system);
    memory.dwLength = sizeof(memory);
    GlobalMemoryStatus(&memory);
    wsprintfW(line, L"CPU tipo %lu nivel %u revisao %u\r\nRAM total %lu bytes; disponivel %lu bytes\r\nTela %d x %d\r\n",
              system.dwProcessorType, (unsigned)system.wProcessorLevel,
              (unsigned)system.wProcessorRevision, memory.dwTotalPhys,
              memory.dwAvailPhys, GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
    record(line);
    record(L"Consultando CPU do fabricante...\r\n");
    processor.version = 1;
    ok = KernelIoControl(AXIA_CPU, NULL, 0, &processor, sizeof(processor), &returned);
    if (ok) {
        processor.core[39] = processor.name[39] = processor.vendor[99] = 0;
        wsprintfW(line, L"Nucleo: %s; processador: %s\r\nFabricante: %s\r\nInstrucoes: 0x%08lX; clock informado: %lu\r\n",
                  processor.core, processor.name, processor.vendor,
                  processor.instruction_set, processor.clock_speed);
    } else wsprintfW(line, L"Consulta CPU erro %lu\r\n", GetLastError());
    record(line);
}

static void root_info(void)
{
    HANDLE search;
    unsigned int count = 0;
    DWORD error;
    record(L"\r\n[Diretorios da raiz]\r\n");
    search = FindFirstFileW(L"\\*", &root_entry);
    if (search == INVALID_HANDLE_VALUE) {
        wsprintfW(line, L"Busca indisponivel: %lu\r\n", GetLastError());
        record(line);
        return;
    }
    do {
        if (root_entry.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) {
            root_entry.cFileName[MAX_PATH - 1] = 0;
            wsprintfW(line, L"%s\r\n", root_entry.cFileName);
            record(line);
            count++;
        }
    } while (FindNextFileW(search, &root_entry));
    error = GetLastError();
    FindClose(search);
    wsprintfW(line, L"Diretorios: %u; codigo final: %lu\r\n", count, error);
    record(line);
}

static void device_info(void)
{
    HMODULE core = GetModuleHandleW(L"coredll.dll");
    FindFirstFn first = core ? (FindFirstFn)GetProcAddressW(core, L"FindFirstDevice") : NULL;
    FindNextFn next = core ? (FindNextFn)GetProcAddressW(core, L"FindNextDevice") : NULL;
    HANDLE search;
    DWORD error = 0;
    unsigned int count = 0;
    record(L"\r\n[Dispositivos com nome legado]\r\n");
    if (!first || !next) { record(L"API indisponivel\r\n"); return; }
    device.dwSize = sizeof(device);
    search = first(DeviceSearchByLegacyName, L"*", &device);
    if (search == INVALID_HANDLE_VALUE) {
        error = GetLastError();
    } else {
        do {
            device.szLegacyName[5] = 0;
            device.szDeviceKey[MAX_PATH - 1] = 0;
            wsprintfW(line, L"%s\r\n  Registro: %s\r\n", device.szLegacyName,
                      device.szDeviceKey[0] ? device.szDeviceKey : L"indisponivel");
            record(line);
            if (device.szDeviceKey[0]) registry_dll(device.szDeviceKey);
            count++;
            if (count >= MAX_DEVICES) break;
            device.dwSize = sizeof(device);
            if (!next(search, &device)) { error = GetLastError(); break; }
        } while (TRUE);
        FindClose(search);
    }
    wsprintfW(line, L"Itens: %u; codigo final: %lu%s\r\n", count, error,
              count == MAX_DEVICES ? L"; limite atingido" : L"");
    record(line);
}

/* Enumerate selected driver configuration, never modify it. Limit names,
 * data and count so malformed or unexpectedly large values cannot grow the
 * report without bound. Unhandled types are identified, not interpreted. */
static void registry_settings(void)
{
    static const WCHAR *paths[] = {
        L"Drivers\\BuiltIn\\FMC", L"Drivers\\BuiltIn\\COLUMBUS_SDHC",
        L"Drivers\\BuiltIn\\SDBusDriver", L"Drivers\\BuiltIn\\Serial0",
        L"Drivers\\BuiltIn\\Serial1", L"Drivers\\BuiltIn\\Serial2",
        L"Drivers\\BuiltIn\\I2C", L"Drivers\\BuiltIn\\spi",
        L"Drivers\\BuiltIn\\AsyncBus\\dwspi", L"Drivers\\BuiltIn\\Scaler",
        L"Drivers\\BuiltIn\\BackLight", L"Drivers\\BuiltIn\\Display",
        L"System\\StorageManager"
    };
    WCHAR name[128];
    HKEY key;
    DWORD i, index, name_len, data_len, type, number;
    LONG result;
    record(L"\r\n[Configuracoes dos drivers selecionados]\r\n");
    for (i = 0; i < sizeof(paths) / sizeof(paths[0]); i++) {
        wsprintfW(line, L"\r\n%s\r\n", paths[i]);
        record(line);
        result = RegOpenKeyExW(HKEY_LOCAL_MACHINE, paths[i], 0, KEY_READ, &key);
        if (result != ERROR_SUCCESS) {
            wsprintfW(line, L"  Chave indisponivel: %ld\r\n", result);
            record(line);
            continue;
        }
        for (index = 0; index < 64; index++) {
            name_len = 128;
            data_len = sizeof(value);
            type = 0;
            name[0] = value[0] = 0;
            result = RegEnumValueW(key, index, name, &name_len, NULL, &type,
                                   (BYTE *)value, &data_len);
            if (result == ERROR_NO_MORE_ITEMS) break;
            name[127] = 0;
            value[255] = 0;
            if (result != ERROR_SUCCESS) {
                wsprintfW(line, L"  Valor %lu: erro %ld\r\n", index, result);
            } else if ((type == REG_SZ || type == REG_EXPAND_SZ) &&
                       data_len >= sizeof(WCHAR)) {
                wsprintfW(line, L"  %s = %s (tipo %lu)\r\n", name, value, type);
            } else if (type == REG_DWORD && data_len == sizeof(DWORD)) {
                const BYTE *p = (const BYTE *)value;
                number = (DWORD)p[0] | ((DWORD)p[1] << 8) |
                         ((DWORD)p[2] << 16) | ((DWORD)p[3] << 24);
                wsprintfW(line, L"  %s = 0x%08lX (%lu)\r\n", name, number, number);
            } else {
                wsprintfW(line, L"  %s: tipo %lu, %lu bytes\r\n", name, type, data_len);
            }
            record(line);
        }
        if (index == 64) record(L"  Limite de valores atingido\r\n");
        RegCloseKey(key);
    }
}

static void boot_info(void)
{
    DWORD returned = 0;
    BOOL ok;
    record(L"\r\n[Metadados opcionais do carregador]\r\nConsultando...\r\n");
    ok = KernelIoControl(AXIA_BOOT, NULL, 0, &boot, sizeof(boot), &returned);
    if (!ok) wsprintfW(line, L"Consulta indisponivel: %lu\r\n", GetLastError());
    else if (returned < sizeof(boot)) wsprintfW(line, L"Resposta incompleta: %lu bytes\r\n", returned);
    else wsprintfW(line, L"Endereco: 0x%08lX; tamanho: %lu; deslocamento: 0x%08lX\r\n",
                   boot.address, boot.size, boot.offset);
    record(line);
}

void WinMainCRTStartup(void)
{
    DWORD n, written, error = 0;
    WORD bom = 0xfeff;
    for (n = 0; n < 10; n++) {
        if (n == 0) lstrcpyW(report_path, L"\\ResidentFlash\\AXIAINFO.TXT");
        else wsprintfW(report_path, L"\\ResidentFlash\\AXIAINF%lu.TXT", n);
        report = CreateFileW(report_path, GENERIC_WRITE, FILE_SHARE_READ, NULL,
                             CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
        if (report != INVALID_HANDLE_VALUE) break;
        error = GetLastError();
        if (error != ERROR_FILE_EXISTS && error != ERROR_ALREADY_EXISTS) break;
    }
    if (report == INVALID_HANDLE_VALUE) {
        wsprintfW(line, L"Nao foi possivel criar o relatorio. Erro %lu", error);
        MessageBoxW(NULL, line, L"Axia - Inventario", MB_OK);
        ExitProcess(1);
    }
    if (!WriteFile(report, &bom, sizeof(bom), &written, NULL) || written != sizeof(bom))
        write_failed = TRUE;
    record(L"Axia - inventario Windows CE\r\nRelatorio de consultas; nao e copia do firmware.\r\n");
    system_info();
    root_info();
    device_info();
    registry_settings();
    boot_info();
    record(L"\r\n[FIM DO INVENTARIO]\r\n");
    CloseHandle(report);
    wsprintfW(line, L"%s\r\n%s", write_failed ? L"Erro ao gravar:" : L"Relatorio criado:", report_path);
    MessageBoxW(NULL, line, L"Axia - Inventario", MB_OK);
    ExitProcess(write_failed ? 1 : 0);
}
