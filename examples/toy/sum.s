; Sum 1..n for the PC-PORT toy CPU (see crates/arch-toy/src/lib.rs for the ISA).
; n = byte at mem[r2]; the result is stored at mem[r2 + 4].
.entry main
.func main
main:
    ldb  r1, 0(r2)
    li   r3, 0          ; sum
    li   r4, 0          ; i
    li   r5, 1
loop:
    cmp  r4, r1
    beq  done
    add  r4, r4, r5
    add  r3, r3, r4
    b    loop
done:
    stw  r3, 4(r2)
    halt
.string "sum example"
