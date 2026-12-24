// copy.h - memmove for dc-dl and dc-bt on x86_64.
//
// The C library of the build image (Alpine 3.25, musl 1.2.6-r7) has it in plain
// C there, which copies single bytes when the two ranges overlap and are not
// aligned alike: 2 GB/s instead of the 20 of the assembler in musl 1.2.5.
// libtorrent does that with much of what it transfers, and dc-bt needed a third
// more time of its own for an upload. This one takes the place of the library's
// for everything that is linked into the program. Included by one source file
// of each program; tools/dcbt/copy-test.cpp checks it whenever one is built.
//
// Whatever is written last was read first. Up to 64 bytes are read completely
// before anything is written. Above that, 16 bytes at a time towards the end
// that is not in the way, and from 1 KiB on the processor's own instruction
// (upwards only; downwards it is slow).

#ifndef DCCOMMON_COPY_H
#define DCCOMMON_COPY_H

#if defined(__x86_64__) && defined(__LP64__)

asm(R"(
	.pushsection .text.memmove,"ax",@progbits
	.globl memmove
	.type memmove,@function
	.p2align 5
memmove:
	.cfi_startproc
	endbr64
	movq %rdi, %rax
	cmpq $16, %rdx
	jb 10f
	movdqu (%rsi), %xmm0
	movdqu -16(%rsi,%rdx), %xmm1
	cmpq $32, %rdx
	jbe 1f
	cmpq $64, %rdx
	ja 2f
	movdqu 16(%rsi), %xmm2
	movdqu -32(%rsi,%rdx), %xmm3
	movdqu %xmm2, 16(%rdi)
	movdqu %xmm3, -32(%rdi,%rdx)
1:	movdqu %xmm0, (%rdi)
	movdqu %xmm1, -16(%rdi,%rdx)
	ret

2:	movq %rdi, %rcx
	subq %rsi, %rcx
	cmpq %rdx, %rcx
	jb 6f                       # the target begins inside the source
	cmpq $1024, %rdx
	jae 4f
	leaq -16(%rdx), %r8         # upwards; the last 16 bytes are in xmm1
	xorl %ecx, %ecx
	.p2align 4
3:	movdqu (%rsi,%rcx), %xmm2
	movdqu %xmm2, (%rdi,%rcx)
	addq $16, %rcx
	cmpq %r8, %rcx
	jb 3b
	movdqu %xmm1, -16(%rdi,%rdx)
	ret

4:	leaq (%rdi,%rdx), %r8       # from the first aligned address of the target
	leaq 15(%rdi), %rcx
	andq $-16, %rcx
	subq %rdi, %rcx
	addq %rcx, %rsi
	addq %rcx, %rdi
	subq %rcx, %rdx
	movq %rdx, %rcx
	shrq $3, %rcx
	rep movsq
	movdqu %xmm0, (%rax)
	movdqu %xmm1, -16(%r8)
	ret

	.p2align 4
6:	movdqu -16(%rsi,%rdx), %xmm2 # downwards; the first 16 bytes are in xmm0
	movdqu %xmm2, -16(%rdi,%rdx)
	subq $16, %rdx
	cmpq $16, %rdx
	ja 6b
	movdqu %xmm0, (%rdi)
	ret

10:	cmpl $8, %edx
	jb 11f
	movq (%rsi), %rcx
	movq -8(%rsi,%rdx), %r8
	movq %rcx, (%rdi)
	movq %r8, -8(%rdi,%rdx)
	ret
11:	cmpl $4, %edx
	jb 12f
	movl (%rsi), %ecx
	movl -4(%rsi,%rdx), %r8d
	movl %ecx, (%rdi)
	movl %r8d, -4(%rdi,%rdx)
	ret
12:	testl %edx, %edx
	je 13f
	movq %rdx, %r9              # the first, the middle and the last one
	shrq $1, %r9
	movzbl (%rsi), %ecx
	movzbl (%rsi,%r9), %r10d
	movzbl -1(%rsi,%rdx), %r8d
	movb %cl, (%rdi)
	movb %r10b, (%rdi,%r9)
	movb %r8b, -1(%rdi,%rdx)
13:	ret
	.cfi_endproc
	.size memmove, .-memmove
	.popsection
)");

#endif

#endif
