/* CE stream driver calling a linked Rust leaf function and returning to CE. */
#define _WIN32_WCE 0x0600
#include <windows.h>
extern DWORD axia_rust_privileged(DWORD value);
extern DWORD axia_rust_state(DWORD selector);
extern DWORD axia_rust_stack_pointer(DWORD unused);
extern DWORD axia_call_with_stack(DWORD (*function)(DWORD),void *stack_top,DWORD argument);
static DWORD probe_stack[1024] __attribute__((aligned(8)));
static volatile DWORD load_reason;
BOOL WINAPI DllMain(HANDLE module,DWORD reason,LPVOID reserved)
{ (void)module; (void)reserved; load_reason=reason; return TRUE; }
DWORD WINAPI AXQ_Init(DWORD context,DWORD bus)
{ DWORD cpsr; (void)context; (void)bus; __asm__ volatile("mrs %0, cpsr":"=r"(cpsr)); return (cpsr&31)==16?0:0x41584941; }
BOOL WINAPI AXQ_Deinit(DWORD c) { return c==0x41584941; }
DWORD WINAPI AXQ_Open(DWORD c,DWORD access,DWORD share)
{ (void)access; (void)share; return c==0x41584941?0x51415849:0; }
BOOL WINAPI AXQ_Close(DWORD c) { return c==0x51415849; }
DWORD WINAPI AXQ_Read(DWORD c,LPVOID p,DWORD n) { (void)c;(void)p;(void)n;return (DWORD)-1; }
DWORD WINAPI AXQ_Write(DWORD c,LPCVOID p,DWORD n) { (void)c;(void)p;(void)n;return (DWORD)-1; }
DWORD WINAPI AXQ_Seek(DWORD c,LONG amount,DWORD mode)
{
    DWORD cpsr;
    if(c!=0x51415849 || mode!=FILE_BEGIN) return (DWORD)-1;
    __asm__ volatile("mrs %0, cpsr":"=r"(cpsr));
    if(amount==0) return 0x41580000 | (cpsr&31);
    if((cpsr&31)==16) return (DWORD)-1;
    if(amount==1) return axia_rust_privileged(0x12345678);
    if(amount==2) return axia_rust_privileged(0);
    if(amount>=3 && amount<=7) return axia_rust_state((DWORD)amount-3);
    if(amount==8) {
        DWORD before,after,observed,result=0;
        probe_stack[0]=0x19a25c67;
        __asm__ volatile("mov %0, sp":"=r"(before));
        observed=axia_call_with_stack(axia_rust_stack_pointer,&probe_stack[1024],0);
        __asm__ volatile("mov %0, sp":"=r"(after));
        if(observed>(DWORD)&probe_stack[0] && observed<=(DWORD)&probe_stack[1024]) result|=1;
        if(before==after) result|=2;
        if(probe_stack[0]==0x19a25c67) result|=4;
        return 0x41530000 | result;
    }
    return (DWORD)-1;
}
BOOL WINAPI AXQ_IOControl(DWORD c,DWORD code,PBYTE in,DWORD inlen,PBYTE out,DWORD outlen,PDWORD actual)
{ (void)c;(void)code;(void)in;(void)inlen;(void)out;(void)outlen;(void)actual;return FALSE; }
void WINAPI AXQ_PowerUp(DWORD c) { (void)c; }
void WINAPI AXQ_PowerDown(DWORD c) { (void)c; }
