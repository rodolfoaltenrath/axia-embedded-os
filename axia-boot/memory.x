/* QEMU mps2-an385 only. These addresses are not for the Lenoxx GP-430. */
MEMORY
{
  FLASH : ORIGIN = 0x00000000, LENGTH = 4M
  RAM   : ORIGIN = 0x20000000, LENGTH = 4M
}
