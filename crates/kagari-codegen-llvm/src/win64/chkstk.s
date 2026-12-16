# Windows x64 prolog helper. RAX contains the pending allocation and
# must survive for the caller's subq. Only R10, R11 and flags may change.
# Start at the caller's pre-call RSP. Touch at most 4096 bytes apart,
# including the exact bottom, without moving RSP or saving any registers.
        .text
        .globl __chkstk
        .p2align 4
__chkstk:
        leaq 8(%rsp), %r10
        movq %r10, %r11
        subq %rax, %r11
1:
        subq $4096, %r10
        cmpq %r11, %r10
        jbe 2f
        testb %al, (%r10)
        jmp 1b
2:
        testb %al, (%r11)
        retq
