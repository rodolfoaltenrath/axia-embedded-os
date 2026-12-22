/* Temporary CE driver. Only register reads, no page-table or memory access. */
#define _WIN32_WCE 0x0600
#include <windows.h>
extern DWORD axia_mmu_state(DWORD selector);

BOOL WINAPI DllMain(HANDLE m,DWORD r,LPVOID p) { (void)m;(void)r;(void)p;return TRUE; }
DWORD WINAPI AXQ_Init(DWORD c,DWORD b) {
    DWORD cpsr; (void)c;(void)b;
    __asm__ volatile("mrs %0, cpsr":"=r"(cpsr));
    return (cpsr&31)==16?0:0x41584941;
}
BOOL WINAPI AXQ_Deinit(DWORD c) { return c==0x41584941; }
DWORD WINAPI AXQ_Open(DWORD c,DWORD a,DWORD s) { (void)a;(void)s;return c==0x41584941?0x51415849:0; }
BOOL WINAPI AXQ_Close(DWORD c) { return c==0x51415849; }
DWORD WINAPI AXQ_Read(DWORD c,LPVOID p,DWORD n) { (void)c;(void)p;(void)n;return (DWORD)-1; }
DWORD WINAPI AXQ_Write(DWORD c,LPCVOID p,DWORD n) { (void)c;(void)p;(void)n;return (DWORD)-1; }
DWORD WINAPI AXQ_Seek(DWORD c,LONG amount,DWORD mode) {
    DWORD cpsr;
    if(c!=0x51415849 || mode!=FILE_BEGIN) return (DWORD)-1;
    __asm__ volatile("mrs %0, cpsr":"=r"(cpsr));
    if(amount==0) return 0x41580000 | (cpsr&31);
    if((cpsr&31)==16 || amount<1 || amount>8) return (DWORD)-1;
    return axia_mmu_state((DWORD)amount-1);
}
BOOL WINAPI AXQ_IOControl(DWORD c,DWORD code,PBYTE in,DWORD il,PBYTE out,DWORD ol,PDWORD actual)
{ (void)c;(void)code;(void)in;(void)il;(void)out;(void)ol;(void)actual;return FALSE; }
void WINAPI AXQ_PowerUp(DWORD c) { (void)c; }
void WINAPI AXQ_PowerDown(DWORD c) { (void)c; }
