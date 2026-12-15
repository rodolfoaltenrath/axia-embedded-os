/* Minimal stream driver: no hardware, memory access, imports or persistence. */
#define _WIN32_WCE 0x0600
#include <windows.h>
#include <winioctl.h>

extern BOOL WINAPI KernelIoControl(DWORD, LPVOID, DWORD, LPVOID, DWORD, LPDWORD);
extern BOOL WINAPI KernelLibIoControl(HANDLE, DWORD, LPVOID, DWORD, LPVOID, DWORD, LPDWORD);
static struct { DWORD address, size, offset; } boot_params;
static DWORD boot_ok, boot_error, boot_returned;
static DWORD chain_query_bytes, chain_query_error, chain_state;
static DWORD chain_next, chain_toc;
static DWORD romhdr_words[21];
static BOOL romhdr_ready;
static DWORD module_words[8], module_name_words[16];
static BOOL module_ready;
static DWORD dump_base, dump_size, dump_pos;
static BOOL dump_ready;

/* Force a relocation entry so the CE loader can place the DLL elsewhere. */
static volatile DWORD load_reason;
BOOL WINAPI DllMain(HANDLE module, DWORD reason, LPVOID reserved)
{ (void)module; (void)reserved; load_reason = reason; return TRUE; }
DWORD WINAPI AXQ_Init(DWORD context, DWORD bus)
{
    DWORD cpsr;
    (void)context; (void)bus;
    /* Reading CPSR is allowed in ARM user mode too. Return failure there;
     * success means Init observed a non-user CPU mode, not that later calls
     * necessarily execute with the same privileges. */
    __asm__ volatile ("mrs %0, cpsr" : "=r" (cpsr));
    return (cpsr & 0x1f) == 0x10 ? 0 : 0x41584941;
}
BOOL WINAPI AXQ_Deinit(DWORD context)
{ return context == 0x41584941; }
DWORD WINAPI AXQ_Open(DWORD context, DWORD access, DWORD share)
{ (void)access; (void)share; return context == 0x41584941 ? 0x51415849 : 0; }
BOOL WINAPI AXQ_Close(DWORD context)
{ return context == 0x51415849; }
DWORD WINAPI AXQ_Read(DWORD context, LPVOID buffer, DWORD count)
{
    DWORD i, cpsr;
    BYTE *out = (BYTE *)buffer;
    const volatile BYTE *src;
    __asm__ volatile ("mrs %0, cpsr" : "=r" (cpsr));
    if (context != 0x51415849 || !dump_ready || !out || count > 4096 ||
        (cpsr & 0x1f) == 0x10 || dump_pos > dump_size) return (DWORD)-1;
    if (count > dump_size - dump_pos) count = dump_size - dump_pos;
    src = (const volatile BYTE *)(dump_base + dump_pos);
    for (i = 0; i < count; ++i) out[i] = src[i];
    dump_pos += count;
    return count;
}
DWORD WINAPI AXQ_Write(DWORD context, LPCVOID buffer, DWORD count)
{ (void)context; (void)buffer; (void)count; return (DWORD)-1; }
DWORD WINAPI AXQ_Seek(DWORD context, LONG amount, DWORD mode)
{
    DWORD cpsr, midr;
    if (context != 0x51415849 || mode != FILE_BEGIN) return (DWORD)-1;
    if (amount == 42) {
        __asm__ volatile ("mrs %0, cpsr" : "=r" (cpsr));
        dump_ready = FALSE;
        if ((cpsr & 0x1f) == 0x10 || !romhdr_ready || romhdr_words[2] < 0x80000000 ||
            romhdr_words[3] <= romhdr_words[2] || romhdr_words[3] - romhdr_words[2] > 0x01000000)
            return 0x415d0000;
        dump_base = romhdr_words[2]; dump_size = romhdr_words[3] - dump_base; dump_pos = 0;
        dump_ready = TRUE;
        return 0x415d0001;
    }
    if ((amount >= 100 && amount <= 323) || (amount >= 500 && amount <= 627)) {
        DWORD index, start, end, base, name, i, is_file = amount >= 500;
        volatile BYTE *destination = (volatile BYTE *)module_name_words;
        __asm__ volatile ("mrs %0, cpsr" : "=r" (cpsr));
        if ((cpsr & 0x1f) == 0x10 || !romhdr_ready) return (DWORD)-1;
        if (amount >= 300 && amount <= 323) {
            if (!module_ready || amount > 323) return (DWORD)-1;
            index = amount - 300;
            return index < 8 ? module_words[index] : module_name_words[index - 8];
        }
        if (!is_file && amount > 227) return (DWORD)-1;
        module_ready = FALSE;
        index = amount - (is_file ? 500 : 100);
        start = romhdr_words[2]; end = romhdr_words[3];
        if (romhdr_words[4] > 128 || romhdr_words[12] > 128 ||
            index >= (is_file ? romhdr_words[12] : romhdr_words[4]) || start >= end ||
            start < 0x80000000 || chain_toc < start || chain_toc > end ||
            end - chain_toc < 84 || romhdr_words[4] > (end - chain_toc - 84) / 32)
            return 0x415c0000;
        base = chain_toc + 84 + (is_file ? romhdr_words[4] * 32 + index * 28 : index * 32);
        if (base < chain_toc || base > end || end - base < (is_file ? 28 : 32)) return 0x415c0000;
        for (i = 0; i < 8; ++i) module_words[i] = i < (is_file ? 7 : 8) ? ((volatile DWORD *)base)[i] : 0;
        for (i = 0; i < 64; ++i) destination[i] = 0;
        name = module_words[is_file ? 5 : 4];
        if (name >= start && name < end) {
            for (i = 0; i < 63 && i < end - name; ++i) {
                BYTE ch = ((volatile BYTE *)name)[i];
                destination[i] = ch;
                if (!ch) break;
            }
        }
        module_ready = TRUE;
        return 0x415c0001;
    }
    if (amount >= 20 && amount <= 41) {
        DWORD i, ptr;
        __asm__ volatile ("mrs %0, cpsr" : "=r" (cpsr));
        if ((cpsr & 0x1f) == 0x10) return (DWORD)-1;
        if (amount == 20) {
            romhdr_ready = FALSE;
            ptr = chain_toc;
            if (ptr < 0x80000000 || (ptr & 3) || ptr > 0xffffffab) return 0x415b0000;
            for (i = 0; i < 21; ++i) romhdr_words[i] = ((volatile DWORD *)ptr)[i];
            romhdr_ready = TRUE;
            return 0x415b0001;
        }
        return romhdr_ready ? romhdr_words[amount - 21] : (DWORD)-1;
    }
    if (amount >= 9 && amount <= 14) {
        MEMORY_BASIC_INFORMATION info;
        DWORD ptr, end;
        __asm__ volatile ("mrs %0, cpsr" : "=r" (cpsr));
        if ((cpsr & 0x1f) == 0x10) return (DWORD)-1;
        if (amount == 9) {
            chain_query_bytes = chain_query_error = chain_state = chain_next = chain_toc = 0;
            ptr = (DWORD)KernelLibIoControl((HANDLE)1, 2, NULL, 0, NULL, 0, NULL);
            if (ptr < 0x80000000 || (ptr & 3) || ptr > 0xfffffff7) return 0x415a0000;
            SetLastError(0);
            chain_query_bytes = VirtualQuery((LPCVOID)ptr, &info, sizeof(info));
            chain_query_error = GetLastError();
            if (chain_query_bytes >= sizeof(info)) {
                chain_state = info.State;
                end = (DWORD)info.BaseAddress + info.RegionSize;
                if (info.State == MEM_COMMIT && ((DWORD)info.BaseAddress > ptr || end < ptr || end - ptr < 8 ||
                    (info.Protect & (PAGE_NOACCESS | PAGE_GUARD)) || !(info.Protect &
                    (PAGE_READONLY | PAGE_READWRITE | PAGE_WRITECOPY | PAGE_EXECUTE_READ |
                     PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY)))) return 0x415a0002;
            }
            /* The pointer comes directly from the kernel ROM-chain API.
             * VirtualQuery can describe the caller's user address space, so
             * MEM_FREE is not proof that kernel mappings are absent. This
             * direct two-word read can still fault or hang the whole system. */
            chain_next = ((volatile DWORD *)ptr)[0];
            chain_toc = ((volatile DWORD *)ptr)[1];
            return 0x415a0003;
        }
        if (amount == 10) return chain_query_bytes;
        if (amount == 11) return chain_query_error;
        if (amount == 12) return chain_state;
        if (amount == 13) return chain_next;
        return chain_toc;
    }
    if (amount == 8) {
        /* CE's KLibGetROMChain convention returns an address as BOOL.
         * Return it unchanged; do not dereference the address. */
        __asm__ volatile ("mrs %0, cpsr" : "=r" (cpsr));
        if ((cpsr & 0x1f) == 0x10) return (DWORD)-1;
        SetLastError(0);
        return (DWORD)KernelLibIoControl((HANDLE)1, 2, NULL, 0, NULL, 0, NULL);
    }
    if (amount >= 2 && amount <= 7) {
        __asm__ volatile ("mrs %0, cpsr" : "=r" (cpsr));
        if ((cpsr & 0x1f) == 0x10) return (DWORD)-1;
        if (amount == 2) {
            boot_params.address = boot_params.size = boot_params.offset = 0;
            boot_returned = 0;
            SetLastError(0);
            boot_ok = KernelIoControl(CTL_CODE(FILE_DEVICE_HAL, 57, METHOD_BUFFERED, FILE_ANY_ACCESS),
                                      NULL, 0, &boot_params, sizeof(boot_params), &boot_returned);
            boot_error = GetLastError();
            return 0x41590000 | (boot_ok ? 1 : 0);
        }
        if (amount == 3) return boot_error;
        if (amount == 4) return boot_returned;
        if (!boot_ok || boot_returned < sizeof(boot_params)) return (DWORD)-1;
        if (amount == 5) return boot_params.address;
        if (amount == 6) return boot_params.size;
        return boot_params.offset;
    }
    if (amount == 1) {
        /* ARM CP15 Main ID Register: identification only; no memory mapping. */
        __asm__ volatile ("mrs %0, cpsr" : "=r" (cpsr));
        if ((cpsr & 0x1f) == 0x10) return (DWORD)-1;
        __asm__ volatile ("mrc p15, 0, %0, c0, c0, 0" : "=r" (midr));
        return midr;
    }
    if (amount != 0) return (DWORD)-1;
    __asm__ volatile ("mrs %0, cpsr" : "=r" (cpsr));
    return 0x41580000 | (cpsr & 0x1f);
}
BOOL WINAPI AXQ_IOControl(DWORD context, DWORD code, PBYTE in, DWORD in_len,
                          PBYTE out, DWORD out_len, PDWORD actual)
{ (void)context; (void)code; (void)in; (void)in_len; (void)out; (void)out_len; (void)actual; return FALSE; }
void WINAPI AXQ_PowerUp(DWORD context) { (void)context; }
void WINAPI AXQ_PowerDown(DWORD context) { (void)context; }
