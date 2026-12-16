/* CE stream driver calling a linked Rust leaf function and returning to CE. */
#define _WIN32_WCE 0x0600
#include <windows.h>
#include "kernel-probe-info.h"
extern DWORD axia_rust_privileged(DWORD value);
extern DWORD axia_rust_state(DWORD selector);
extern DWORD axia_rust_stack_pointer(DWORD unused);
extern DWORD axia_call_with_stack(DWORD (*function)(DWORD),void *stack_top,DWORD argument);
extern DWORD axia_call_kernel_with_stack(void *function,void *stack_top,BYTE *frame,DWORD length);
typedef void (WINAPI *CacheRangeFn)(LPVOID,DWORD,DWORD);
static DWORD probe_stack[1024] __attribute__((aligned(8)));
static DWORD kernel_stack[131072] __attribute__((aligned(8)));
static BYTE kernel_pixels[261120] __attribute__((aligned(8)));
static DWORD kernel_offsets[64];
static DWORD frame_position;
static BOOL frame_ready;
static DWORD run_kernel_probe(void)
{
    HANDLE file;
    DWORD header[4],n,i,j,hash=2166136261UL,old,result,flags=0,before,after;
    BYTE *image=NULL;
    HMODULE core;
    CacheRangeFn sync;
    frame_ready=FALSE; frame_position=0;
    file=CreateFileW(L"\\ResidentFlash\\AXKRN000.BIN",GENERIC_READ,FILE_SHARE_READ,NULL,OPEN_EXISTING,FILE_ATTRIBUTE_NORMAL,NULL);
    if(file==INVALID_HANDLE_VALUE) return 0x41550001;
    if(!ReadFile(file,header,sizeof(header),&n,NULL) || n!=sizeof(header) || header[0]!=0x504b5841UL ||
       header[1]!=KERNEL_IMAGE_SIZE || header[2]!=KERNEL_ENTRY || header[3]!=KERNEL_RELOCS || header[3]>64 ||
       GetFileSize(file,NULL)!=KERNEL_FILE_SIZE || !ReadFile(file,kernel_offsets,header[3]*4,&n,NULL) || n!=header[3]*4) {
        CloseHandle(file); return 0x41550002;
    }
    image=(BYTE *)VirtualAlloc(NULL,header[1],MEM_COMMIT|MEM_RESERVE,PAGE_READWRITE);
    if(!image) { CloseHandle(file); return 0x41550003; }
    if(!ReadFile(file,image,header[1],&n,NULL) || n!=header[1]) { CloseHandle(file); VirtualFree(image,0,MEM_RELEASE); return 0x41550004; }
    CloseHandle(file);
    for(i=0;i<header[1];++i) hash=(hash^image[i])*16777619UL;
    if(hash!=KERNEL_IMAGE_FNV) { VirtualFree(image,0,MEM_RELEASE); return 0x41550005; }
    for(i=0;i<header[3];++i) {
        DWORD value;
        if((kernel_offsets[i]&3) || kernel_offsets[i]>header[1]-4 || kernel_offsets[i]!=kernel_expected_relocs[i]) { VirtualFree(image,0,MEM_RELEASE); return 0x41550006; }
        value=*(DWORD *)(image+kernel_offsets[i]);
        if(value>=header[1] || (DWORD)image>0xffffffffUL-value) { VirtualFree(image,0,MEM_RELEASE); return 0x41550007; }
        for(j=0;j<i;++j) if(kernel_offsets[j]==kernel_offsets[i]) { VirtualFree(image,0,MEM_RELEASE); return 0x41550008; }
    }
    for(i=0;i<header[3];++i) *(DWORD *)(image+kernel_offsets[i])+=(DWORD)image;
    core=GetModuleHandleW(L"coredll.dll"); sync=core?(CacheRangeFn)GetProcAddressW(core,L"CacheRangeFlush"):NULL;
    if(!sync || !VirtualProtect(image,header[1],PAGE_EXECUTE_READ,&old)) { VirtualFree(image,0,MEM_RELEASE); return 0x41550009; }
    sync(image,header[1],0x003);
    for(i=0;i<sizeof(kernel_pixels);++i) kernel_pixels[i]=0;
    kernel_stack[0]=0x19a25c67;
    __asm__ volatile("mov %0, sp":"=r"(before));
    result=axia_call_kernel_with_stack(image+header[2],&kernel_stack[131072],kernel_pixels,sizeof(kernel_pixels));
    __asm__ volatile("mov %0, sp":"=r"(after));
    if(result==0x41584b52) flags|=1;
    if(before==after) flags|=2;
    if(kernel_stack[0]==0x19a25c67) flags|=4;
    for(i=0;i<sizeof(kernel_pixels);++i) if(kernel_pixels[i]) { flags|=8; break; }
    if(VirtualFree(image,0,MEM_RELEASE)) flags|=16;
    frame_ready=flags==31;
    return 0x41540000 | flags;
}
static volatile DWORD load_reason;
BOOL WINAPI DllMain(HANDLE module,DWORD reason,LPVOID reserved)
{ (void)module; (void)reserved; load_reason=reason; return TRUE; }
DWORD WINAPI AXQ_Init(DWORD context,DWORD bus)
{ DWORD cpsr; (void)context; (void)bus; __asm__ volatile("mrs %0, cpsr":"=r"(cpsr)); return (cpsr&31)==16?0:0x41584941; }
BOOL WINAPI AXQ_Deinit(DWORD c) { return c==0x41584941; }
DWORD WINAPI AXQ_Open(DWORD c,DWORD access,DWORD share)
{ (void)access; (void)share; return c==0x41584941?0x51415849:0; }
BOOL WINAPI AXQ_Close(DWORD c) { return c==0x51415849; }
DWORD WINAPI AXQ_Read(DWORD c,LPVOID p,DWORD n) {
    DWORD i,cpsr; BYTE *out=(BYTE *)p;
    __asm__ volatile("mrs %0, cpsr":"=r"(cpsr));
    if(c!=0x51415849 || !frame_ready || !out || n>4096 || (cpsr&31)==16 || frame_position>sizeof(kernel_pixels)) return (DWORD)-1;
    if(n>sizeof(kernel_pixels)-frame_position) n=sizeof(kernel_pixels)-frame_position;
    for(i=0;i<n;++i) out[i]=kernel_pixels[frame_position+i];
    frame_position+=n;
    return n;
}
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
    if(amount==9) return run_kernel_probe();
    return (DWORD)-1;
}
BOOL WINAPI AXQ_IOControl(DWORD c,DWORD code,PBYTE in,DWORD inlen,PBYTE out,DWORD outlen,PDWORD actual)
{ (void)c;(void)code;(void)in;(void)inlen;(void)out;(void)outlen;(void)actual;return FALSE; }
void WINAPI AXQ_PowerUp(DWORD c) { (void)c; }
void WINAPI AXQ_PowerDown(DWORD c) { (void)c; }
