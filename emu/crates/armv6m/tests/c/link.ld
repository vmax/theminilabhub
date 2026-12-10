/* Flat test image: code, data and bss in one RWX block at 0, stack at the top. */
MEMORY { M (rwx) : ORIGIN = 0, LENGTH = 256K }
SECTIONS
{
  .text : { KEEP(*(.vectors)) *(.text*) *(.rodata*) . = ALIGN(4); } > M
  .data : { *(.data*) . = ALIGN(4); } > M
  .bss  : { *(.bss*) *(COMMON) . = ALIGN(4); } > M
  /DISCARD/ : { *(.ARM.attributes) *(.comment) *(.ARM.exidx*) }
}
