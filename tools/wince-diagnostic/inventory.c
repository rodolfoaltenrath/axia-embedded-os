/* Windows CE inventory and one non-overwriting utility copy; no device opened. */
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
/* CE_VOLUME_INFO from the documented CE interface. This toolchain does not
 * ship storemgr.h; the 32-character arrays and 144-byte size are an
 * experimental ABI assumption, so reject failure and do not infer layout. */
typedef struct {
    DWORD size, attributes, flags, block_size;
    WCHAR store[32], partition[32];
} VolumeInfo;
typedef BOOL (WINAPI *VolumeInfoFn)(LPCWSTR, DWORD, VolumeInfo *);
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
static VolumeInfo volume;
static BYTE text_bytes[8192];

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
static void registry_values(const WCHAR *path)
{
    WCHAR name[128];
    HKEY key;
    DWORD index, name_len, data_len, type, number;
    LONG result;
    wsprintfW(line, L"\r\n%s\r\n", path);
    record(line);
    result = RegOpenKeyExW(HKEY_LOCAL_MACHINE, path, 0, KEY_READ, &key);
    if (result != ERROR_SUCCESS) {
        wsprintfW(line, L"  Chave indisponivel: %ld\r\n", result);
        record(line);
        return;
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
    DWORD i;
    record(L"\r\n[Configuracoes dos drivers selecionados]\r\n");
    for (i = 0; i < sizeof(paths) / sizeof(paths[0]); i++)
        registry_values(paths[i]);
}

/* Profile values may live in filesystem subkeys rather than the profile root. */
static void profile_children(const WCHAR *parent)
{
    WCHAR name[128], path[512];
    HKEY key;
    DWORD index, length;
    LONG result = RegOpenKeyExW(HKEY_LOCAL_MACHINE, parent, 0, KEY_READ, &key);
    if (result != ERROR_SUCCESS) {
        wsprintfW(line, L"Subchaves indisponiveis: %ld\r\n", result);
        record(line);
        return;
    }
    for (index = 0; index < 64; index++) {
        length = 128;
        name[0] = 0;
        result = RegEnumKeyExW(key, index, name, &length, NULL, NULL, NULL, NULL);
        if (result == ERROR_NO_MORE_ITEMS) break;
        if (result != ERROR_SUCCESS || length >= 128) {
            wsprintfW(line, L"Subchave %lu: erro %ld\r\n", index, result);
            record(line);
            continue;
        }
        name[length] = 0;
        wsprintfW(path, L"%s\\%s", parent, name);
        registry_values(path);
    }
    if (index == 64) record(L"Limite de subchaves atingido\r\n");
    RegCloseKey(key);
}

static void storage_profiles(void)
{
    static const WCHAR base[] = L"System\\StorageManager\\Profiles";
    WCHAR name[128], path[256];
    HKEY key;
    DWORD index, length;
    LONG result;
    record(L"\r\n[Perfis de armazenamento]\r\n");
    result = RegOpenKeyExW(HKEY_LOCAL_MACHINE, base, 0, KEY_READ, &key);
    if (result != ERROR_SUCCESS) {
        wsprintfW(line, L"Perfis indisponiveis: %ld\r\n", result);
        record(line);
        return;
    }
    for (index = 0; index < 64; index++) {
        length = 128;
        name[0] = 0;
        result = RegEnumKeyExW(key, index, name, &length, NULL, NULL, NULL, NULL);
        if (result == ERROR_NO_MORE_ITEMS) break;
        if (result != ERROR_SUCCESS || length >= 128) {
            wsprintfW(line, L"Perfil %lu: erro %ld\r\n", index, result);
            record(line);
            continue;
        }
        name[length] = 0;
        wsprintfW(path, L"%s\\%s", base, name);
        registry_values(path);
        profile_children(path);
    }
    if (index == 64) record(L"Limite de perfis atingido\r\n");
    RegCloseKey(key);
}

/* Check configured names without requesting a mount or opening file content. */
static void configured_volume_paths(void)
{
    static const WCHAR *paths[] = {
        L"\\ResidentFlash", L"\\ResidentFlash2", L"\\ResidentFlash3", L"\\Binfs_Part"
    };
    WCHAR pattern[128];
    DWORD i, attributes, error;
    unsigned int count, limit;
    HANDLE search;
    record(L"\r\n[Caminhos de volume configurados]\r\n");
    for (i = 0; i < sizeof(paths) / sizeof(paths[0]); i++) {
        attributes = GetFileAttributesW(paths[i]);
        if (attributes == INVALID_FILE_ATTRIBUTES) {
            error = GetLastError();
            wsprintfW(line, L"%s: indisponivel, erro %lu\r\n", paths[i], error);
        } else {
            wsprintfW(line, L"%s: atributos 0x%08lX\r\n", paths[i], attributes);
        }
        record(line);
        if (attributes == INVALID_FILE_ATTRIBUTES) continue;
        limit = i == 3 ? 1024 : 64;
        wsprintfW(pattern, L"%s\\*", paths[i]);
        search = FindFirstFileW(pattern, &root_entry);
        if (search == INVALID_HANDLE_VALUE) {
            wsprintfW(line, L"  Busca indisponivel: %lu\r\n", GetLastError());
            record(line);
            continue;
        }
        count = 0;
        do {
            root_entry.cFileName[MAX_PATH - 1] = 0;
            wsprintfW(line, L"  %s (atributos 0x%08lX)\r\n",
                      root_entry.cFileName, root_entry.dwFileAttributes);
            record(line);
            count++;
            if (count >= limit) break;
        } while (FindNextFileW(search, &root_entry));
        error = count >= limit ? 0 : GetLastError();
        FindClose(search);
        wsprintfW(line, L"  Itens: %u; codigo final: %lu%s\r\n", count, error,
                  count >= limit ? L"; limite atingido" : L"");
        record(line);
    }
}

static void volume_metadata(void)
{
    static const WCHAR *paths[] = {
        L"\\ResidentFlash", L"\\ResidentFlash2", L"\\ResidentFlash3", L"\\Binfs_Part"
    };
    HMODULE core = GetModuleHandleW(L"coredll.dll");
    VolumeInfoFn query = core ? (VolumeInfoFn)GetProcAddressW(core, L"CeGetVolumeInfo") : NULL;
    DWORD i;
    record(L"\r\n[Metadados dos volumes]\r\n");
    if (!query) { record(L"API indisponivel\r\n"); return; }
    for (i = 0; i < sizeof(paths) / sizeof(paths[0]); i++) {
        volume.size = sizeof(volume);
        volume.attributes = volume.flags = volume.block_size = 0;
        volume.store[0] = volume.partition[0] = 0;
        wsprintfW(line, L"Consultando %s\r\n", paths[i]);
        record(line);
        if (!query(paths[i], 0, &volume)) {
            wsprintfW(line, L"  Consulta indisponivel: %lu\r\n", GetLastError());
        } else {
            volume.store[31] = volume.partition[31] = 0;
            wsprintfW(line, L"  Store: %s; particao: %s\r\n  Atributos: 0x%08lX; flags: 0x%08lX; bloco: %lu\r\n",
                      volume.store, volume.partition, volume.attributes,
                      volume.flags, volume.block_size);
        }
        record(line);
    }
}

/* Find profile references in built-in driver keys without activating them. */
static void driver_storage_profiles(void)
{
    static const WCHAR base[] = L"Drivers\\BuiltIn";
    WCHAR name[128], path[256];
    HKEY root, key;
    DWORD index, length, bytes, type, matched = 0;
    LONG result;
    record(L"\r\n[Perfis declarados por drivers]\r\n");
    result = RegOpenKeyExW(HKEY_LOCAL_MACHINE, base, 0, KEY_READ, &root);
    if (result != ERROR_SUCCESS) {
        wsprintfW(line, L"Chave indisponivel: %ld\r\n", result);
        record(line);
        return;
    }
    for (index = 0; index < 256; index++) {
        length = 128;
        name[0] = 0;
        result = RegEnumKeyExW(root, index, name, &length, NULL, NULL, NULL, NULL);
        if (result == ERROR_NO_MORE_ITEMS) break;
        if (result != ERROR_SUCCESS || length >= 128) {
            wsprintfW(line, L"  Chave %lu: erro %ld\r\n", index, result);
            record(line);
            continue;
        }
        name[length] = 0;
        wsprintfW(path, L"%s\\%s", base, name);
        result = RegOpenKeyExW(HKEY_LOCAL_MACHINE, path, 0, KEY_READ, &key);
        if (result != ERROR_SUCCESS) {
            wsprintfW(line, L"%s: abertura erro %ld\r\n", path, result);
            record(line);
            continue;
        }
        bytes = sizeof(value);
        type = 0;
        value[0] = 0;
        result = RegQueryValueExW(key, L"Profile", NULL, &type, (BYTE *)value, &bytes);
        RegCloseKey(key);
        value[255] = 0;
        if (result == ERROR_SUCCESS && (type == REG_SZ || type == REG_EXPAND_SZ)) {
            wsprintfW(line, L"%s: Profile=%s\r\n", path, value);
            record(line);
            registry_values(path);
            matched++;
        } else if (result != ERROR_FILE_NOT_FOUND) {
            wsprintfW(line, L"%s: Profile erro %ld tipo %lu\r\n", path, result, type);
            record(line);
        }
    }
    RegCloseKey(root);
    wsprintfW(line, L"Chaves examinadas: %lu; perfis encontrados: %lu%s\r\n",
              index, matched, index == 256 ? L"; limite atingido" : L"");
    record(line);
}

static void storage_loading(void)
{
    static const WCHAR path[] = L"System\\StorageManager\\AutoLoad";
    record(L"\r\n[Carregamento de armazenamento]\r\n");
    registry_values(path);
    profile_children(path);
}

static void driver_file_candidates(void)
{
    static const WCHAR *paths[] = {
        L"\\Windows\\NandBlk.dll", L"\\Windows\\emmc.dll",
        L"\\Binfs_Part\\NandBlk.dll", L"\\Binfs_Part\\emmc.dll"
    };
    DWORD i, attributes, error;
    record(L"\r\n[Arquivos candidatos dos drivers de memoria]\r\n");
    for (i = 0; i < sizeof(paths) / sizeof(paths[0]); i++) {
        attributes = GetFileAttributesW(paths[i]);
        if (attributes == INVALID_FILE_ATTRIBUTES) {
            error = GetLastError();
            wsprintfW(line, L"%s: erro %lu\r\n", paths[i], error);
        } else {
            wsprintfW(line, L"%s: atributos 0x%08lX\r\n", paths[i], attributes);
        }
        record(line);
    }
}

/* This ROM FILES entry lacks ROMMODULE in the observed listing. Copy as data
 * without overwriting; never execute it. A failed copy may leave a partial. */
static void copy_nand_utility(void)
{
    const WCHAR *source = L"\\Binfs_Part\\CheckNANDFlashType.exe";
    const WCHAR *destination = L"\\ResidentFlash\\AXNAND.DAT";
    DWORD error;
    record(L"\r\n[Copia da ferramenta NAND para analise estatica]\r\n");
    if (CopyFileW(source, destination, TRUE)) {
        wsprintfW(line, L"Criado: %s\r\n", destination);
    } else {
        error = GetLastError();
        wsprintfW(line, L"Copia nao concluida: erro %lu\r\n", error);
    }
    record(line);
}

/* Active registrations complement the legacy-name enumeration, which may not
 * expose every device. Only textual Key and Name values are included. */
static void active_driver_keys(void)
{
    static const WCHAR base[] = L"Drivers\\Active";
    WCHAR subkey[128], path[256], key_value[256], name_value[128];
    HKEY root, key;
    DWORD index, length, bytes, type, count = 0;
    LONG result;
    record(L"\r\n[Registros ativos do gerenciador de dispositivos]\r\n");
    result = RegOpenKeyExW(HKEY_LOCAL_MACHINE, base, 0, KEY_READ, &root);
    if (result != ERROR_SUCCESS) {
        wsprintfW(line, L"Chave indisponivel: %ld\r\n", result);
        record(line);
        return;
    }
    for (index = 0; index < 256; index++) {
        length = 128;
        subkey[0] = 0;
        result = RegEnumKeyExW(root, index, subkey, &length, NULL, NULL, NULL, NULL);
        if (result == ERROR_NO_MORE_ITEMS) break;
        if (result != ERROR_SUCCESS || length >= 128) {
            wsprintfW(line, L"Entrada %lu: erro %ld\r\n", index, result);
            record(line);
            continue;
        }
        subkey[length] = 0;
        wsprintfW(path, L"%s\\%s", base, subkey);
        result = RegOpenKeyExW(HKEY_LOCAL_MACHINE, path, 0, KEY_READ, &key);
        if (result != ERROR_SUCCESS) {
            wsprintfW(line, L"%s: erro %ld\r\n", path, result);
            record(line);
            continue;
        }
        bytes = sizeof(key_value); type = 0; key_value[0] = 0;
        result = RegQueryValueExW(key, L"Key", NULL, &type, (BYTE *)key_value, &bytes);
        if (result != ERROR_SUCCESS || type != REG_SZ) key_value[0] = 0;
        key_value[255] = 0;
        bytes = sizeof(name_value); type = 0; name_value[0] = 0;
        result = RegQueryValueExW(key, L"Name", NULL, &type, (BYTE *)name_value, &bytes);
        if (result != ERROR_SUCCESS || type != REG_SZ) name_value[0] = 0;
        name_value[127] = 0;
        RegCloseKey(key);
        wsprintfW(line, L"%s: Name=%s; Key=%s\r\n", subkey,
                  name_value[0] ? name_value : L"indisponivel",
                  key_value[0] ? key_value : L"indisponivel");
        record(line);
        count++;
    }
    RegCloseKey(root);
    wsprintfW(line, L"Entradas lidas: %lu%s\r\n", count,
              index == 256 ? L"; limite atingido" : L"");
    record(line);
}

/* Read a bounded prefix of three fixed build-information files, not binaries. */
static void build_texts(void)
{
    static const WCHAR *paths[] = {
        L"\\Binfs_Part\\BSPVersion.txt", L"\\Binfs_Part\\BSPCodebase.txt",
        L"\\Binfs_Part\\ceconfig.h"
    };
    HANDLE file;
    DWORD i, bytes, offset, count, output, error;
    BOOL wide;
    record(L"\r\n[Textos de configuracao da imagem]\r\n");
    for (i = 0; i < sizeof(paths) / sizeof(paths[0]); i++) {
        wsprintfW(line, L"\r\n%s\r\n", paths[i]);
        record(line);
        file = CreateFileW(paths[i], GENERIC_READ, FILE_SHARE_READ, NULL,
                           OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
        if (file == INVALID_HANDLE_VALUE) {
            wsprintfW(line, L"  Abertura indisponivel: %lu\r\n", GetLastError());
            record(line);
            continue;
        }
        bytes = 0;
        if (!ReadFile(file, text_bytes, sizeof(text_bytes), &bytes, NULL)) {
            error = GetLastError();
            CloseHandle(file);
            wsprintfW(line, L"  Leitura indisponivel: %lu\r\n", error);
            record(line);
            continue;
        }
        CloseHandle(file);
        wide = bytes >= 2 && ((text_bytes[0] == 0xff && text_bytes[1] == 0xfe) ||
                             (text_bytes[0] != 0 && text_bytes[1] == 0));
        offset = wide && text_bytes[0] == 0xff && text_bytes[1] == 0xfe ? 2 : 0;
        while (offset < bytes) {
            output = 0;
            while (offset < bytes && output < 240) {
                unsigned int character = text_bytes[offset++];
                if (wide) {
                    if (offset >= bytes) break;
                    character |= (unsigned int)text_bytes[offset++] << 8;
                }
                if (character == 0) character = L'?';
                line[output++] = (WCHAR)character;
            }
            line[output] = 0;
            record(line);
        }
        count = bytes;
        wsprintfW(line, L"\r\n  Bytes lidos: %lu%s\r\n", count,
                  count == sizeof(text_bytes) ? L"; pode haver truncamento" : L"");
        record(line);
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

/* Query only this process's virtual page metadata; never dereference the
 * returned addresses. This is not a kernel or physical-memory scan. */
static void virtual_memory_map(void)
{
    MEMORY_BASIC_INFORMATION info;
    DWORD address, bytes, base, error, i, count, shown, next;
    DWORD probes[7];
    probes[0] = 0;
    probes[1] = 0x10000;
    probes[2] = 0x100000;
    probes[3] = (DWORD)&info;
    probes[4] = (DWORD)&report;
    probes[5] = (DWORD)&virtual_memory_map;
    probes[6] = 0x80000000;
    record(L"\r\n[Mapa virtual deste processo: pontos de consulta]\r\n");
    for (i = 0; i < sizeof(probes) / sizeof(probes[0]); i++) {
        address = probes[i];
        bytes = VirtualQuery((LPCVOID)address, &info, sizeof(info));
        if (bytes < sizeof(info)) {
            error = GetLastError();
            wsprintfW(line, L"Consulta 0x%08lX: bytes %lu erro %lu\r\n",
                      address, bytes, error);
            record(line);
            continue;
        }
        base = (DWORD)info.BaseAddress;
        if (info.State == MEM_COMMIT) {
            wsprintfW(line, L"Consulta 0x%08lX: base 0x%08lX tamanho 0x%08lX estado 0x%08lX protecao 0x%08lX tipo 0x%08lX\r\n",
                      address, base, info.RegionSize, info.State, info.Protect, info.Type);
        } else {
            wsprintfW(line, L"Consulta 0x%08lX: base 0x%08lX tamanho 0x%08lX estado 0x%08lX\r\n",
                      address, base, info.RegionSize, info.State);
        }
        record(line);
    }
    record(L"\r\n[Enumeracao virtual a partir de 0x00010000]\r\n");
    address = 0x10000;
    count = shown = 0;
    while (count < 2048) {
        bytes = VirtualQuery((LPCVOID)address, &info, sizeof(info));
        if (bytes < sizeof(info)) {
            error = GetLastError();
            wsprintfW(line, L"Parou em 0x%08lX: bytes %lu erro %lu\r\n", address, bytes, error);
            record(line);
            break;
        }
        base = (DWORD)info.BaseAddress;
        next = base + info.RegionSize;
        if (!info.RegionSize || base > address || next <= address) {
            record(L"Parou: regiao invalida ou fim do espaco\r\n");
            break;
        }
        count++;
        if (info.State != MEM_FREE) {
            if (info.State == MEM_COMMIT)
                wsprintfW(line, L"Base 0x%08lX tamanho 0x%08lX estado 0x%08lX protecao 0x%08lX tipo 0x%08lX\r\n", base, info.RegionSize, info.State, info.Protect, info.Type);
            else
                wsprintfW(line, L"Base 0x%08lX tamanho 0x%08lX estado 0x%08lX\r\n", base, info.RegionSize, info.State);
            record(line);
            shown++;
        }
        address = next;
    }
    wsprintfW(line, L"Regioes: %lu; nao livres: %lu%s\r\n", count, shown,
              count == 2048 ? L"; limite atingido" : L"");
    record(line);
}

/* Resolve names only; do not activate drivers or load a kernel DLL. */
static void kernel_interface_info(void)
{
    static const WCHAR *names[] = {
        L"LoadKernelLibrary", L"KernelLibIoControl", L"ActivateDeviceEx",
        L"DeactivateDevice", L"RegisterDevice", L"CeOpenCallerBuffer",
        L"CeCloseCallerBuffer"
    };
    HMODULE core = GetModuleHandleW(L"coredll.dll");
    DWORD i, attributes;
    record(L"\r\n[Interfaces candidatas para driver]\r\n");
    if (!core) {
        wsprintfW(line, L"coredll indisponivel: erro %lu\r\n", GetLastError());
        record(line);
        return;
    }
    for (i = 0; i < sizeof(names) / sizeof(names[0]); ++i) {
        FARPROC entry = GetProcAddressW(core, names[i]);
        wsprintfW(line, L"%s: %s\r\n", names[i], entry ? L"nome encontrado" : L"nome nao encontrado");
        record(line);
    }
    attributes = GetFileAttributesW(L"\\Windows\\k.coredll.dll");
    wsprintfW(line, L"\\Windows\\k.coredll.dll: %s\r\n",
              attributes == INVALID_FILE_ATTRIBUTES ? L"nao visivel como arquivo" : L"arquivo visivel");
    record(line);
    record(L"Consulta de nomes apenas; nao demonstra permissao ou funcionamento.\r\n");
}

void WinMainCRTStartup(void)
{
    DWORD n, written, error = 0;
    WORD bom = 0xfeff;
    for (n = 0; n < 10000; n++) {
        if (n == 0) lstrcpyW(report_path, L"\\ResidentFlash\\AXIAINFO.TXT");
        else if (n < 10) wsprintfW(report_path, L"\\ResidentFlash\\AXIAINF%lu.TXT", n);
        else wsprintfW(report_path, L"\\ResidentFlash\\AXIA%04lu.TXT", n);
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
    storage_profiles();
    configured_volume_paths();
    volume_metadata();
    driver_storage_profiles();
    active_driver_keys();
    storage_loading();
    driver_file_candidates();
    copy_nand_utility();
    virtual_memory_map();
    kernel_interface_info();
    build_texts();
    boot_info();
    record(L"\r\n[FIM DO INVENTARIO]\r\n");
    CloseHandle(report);
    wsprintfW(line, L"%s\r\n%s", write_failed ? L"Erro ao gravar:" : L"Relatorio criado:", report_path);
    MessageBoxW(NULL, line, L"Axia - Inventario", MB_OK);
    ExitProcess(write_failed ? 1 : 0);
}
