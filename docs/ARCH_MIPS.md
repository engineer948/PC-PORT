# ARCH_MIPS — design of the PS2 EE CPU (MIPS R5900) support

Normative for `crates/arch-mips`. Sources: public MIPS III/IV architecture documentation and public
R5900 documentation/knowledge; behaviour not documented publicly is marked **UNVERIFIED** and must
be listed in `docs/LESSONS.md` until confirmed by a hardware test. Never copy emulator code (PCSX2 is
GPL-3.0-or-later → compatible, but we still reimplement; RPCS3 GPL-2.0-only → never).

## Step plan (Phase 1 CPU)
1. **Integer core** (this document, §2–§7): decoder, reference interpreter, discovery, lifter, difftests — **DONE 2026-12-01**.
2. Unaligned loads/stores (LWL/LWR/LDL/LDR/SWL/SWR/SDL/SDR) + 128-bit LQ/SQ and upper GPR halves.
3. MMI (parallel 128-bit integer ops), MULT1/DIV1 pipeline-1 ops.
4. COP1 FPU — done (D49, `ps2float` soft-float).
5. COP0 basics (done, D31), then VU0 macro mode: part 1 upper float ops done (D51); part 2 (D54) = DIV/SQRT/Q,
   conversions, moves, ABS/MAX/MINI, CLIP, MAC/status/clip flags, vi registers, CFC2/CTC2 — done. Left: VU0 data
   memory ops (VLQI/VSQI/VLQD/VSQD/VILWR/VISWR), R ops, BC2x. VU1 microcode is a separate architecture.

## 1. Arch id and memory model
- `Arch::name()` = `"mips-r5900"`. Loader: ELF32 little-endian, `e_machine = 8` (MIPS) in `platform-ps2`.
- `MemModel { size: 64 KiB, endian: Little }` for differential tests. Code is fetched from the image
  (Harvard, as in the toy CPU); the runtime memory map (32 MiB RAM, mirrors, scratchpad) comes later.
- Addresses are 32-bit: effective address = low 32 bits of `base + sext(imm16)`.

## 2. Register file (order = `RegId` order)
| ids | names | type | notes |
|---|---|---|---|
| 0–31 | `r0`..`r31` | i64 | low 64 bits of the GPRs; `r0` reads 0, writes ignored |
| 32, 33 | `hi`, `lo` | i64 | |
| 34 | `pc` | i32 | address of the next instruction to execute |
| 35 | `npc` | i32 | address of the instruction after it (delay-slot model) |
| 36 | `ds` | i1 | 1 = the instruction at `pc` is in a branch delay slot |
| 37–224 | 128-bit halves, COP0, FPU, VU0, HI1/LO1, flags, `sa` | | see the `arch-mips` crate doc (D30–D66) |
| 225, 226 | `clk`, `clk_limit` | i64 | D83: `clk` += 1 per completed step (traps do not count); lifted code exits at loop back edges / dynamic jumps when `clk >= clk_limit` (`sanitize_state` sets it to MAX) |
`sanitize_state`: `npc = pc + 4`, `ds = 0`. Disassembly uses ABI names (`zero, at, v0, v1, a0-a3, t0-t7, s0-s7, t8, t9, k0, k1, gp, sp, fp, ra`).

## 3. Execution model (interpreter = oracle)
`step()`: fetch the word at `pc` (misaligned → `Trap(ADEL)`, outside the code segments → `Trap(FETCH)`).
- Non-branch: execute; then `pc = npc; npc = npc + 4; ds = 0`.
- Branch/jump while `ds == 1` → `Trap(UNPREDICTABLE)` (we define it; real hardware is unpredictable).
- Branch/jump (ds == 0): evaluate the condition with the register values **before** the delay slot;
  write the link register if any (`r31` or `rd` = `pc + 8`, sign-extended to 64); then
  - taken: `pc = npc; npc = target; ds = 1`
  - not taken, normal: `pc = npc; npc = npc + 4; ds = 1` (the slot still executes)
  - not taken, *likely* (BxxL): slot is nullified: `pc = npc + 4; npc = pc + 4; ds = 0`
- **Traps** leave the whole state as it was before the instruction (no register/memory writes,
  `pc/npc/ds` unchanged) and return `Trap(code)`.
- Trap codes (= MIPS ExcCode where one exists): `ADEL=4` (load/fetch address error), `ADES=5` (store),
  `SYSCALL=8`, `BREAK=9`, `RI=10` (reserved/unimplemented instruction), `OV=12` (overflow), `TR=13` (trap
  instructions), `UNPREDICTABLE=0x100`, `FETCH=0x101`.
- The difftest stops when `pc` leaves the function's instruction set (see `crates/difftest`).

## 4. Integer instruction semantics (step 1 scope)
"sx32(x)" = sign-extend the low 32 bits to 64. All 32-bit results are written as sx32.
- ALU: `ADDU SUBU ADDIU` (32-bit wrap, sx32); `ADD SUB ADDI` = same but `Trap(OV)` on signed 32-bit overflow;
  `DADDU DSUBU DADDIU` 64-bit wrap; `DADD DSUB DADDI` trap on signed 64-bit overflow;
  `AND OR XOR NOR`; `ANDI ORI XORI` (imm zero-extended); `LUI` (sx32(imm << 16));
  `SLT SLTU SLTI SLTIU` (64-bit compares; SLTIU's imm is sign-extended then compared unsigned).
- Shifts: `SLL SRL SRA` (on low 32 bits, sx32 result; SRL shifts the 32-bit value logically), `SLLV SRLV SRAV`
  (amount = rs & 31), `DSLL DSRL DSRA DSLL32 DSRL32 DSRA32` (amount sa / sa+32), `DSLLV DSRLV DSRAV` (rs & 63).
- Moves: `MFHI MFLO MTHI MTLO`; `MOVZ rd,rs,rt` (if rt == 0), `MOVN` (if rt != 0).
- Multiply/divide (R5900): `MULT/MULTU rd, rs, rt` — 32×32→64 product of the low 32 bits (signed/unsigned);
  `lo = sx32(product[31:0])`, `hi = sx32(product[63:32])`, `rd = lo` (rd may be r0).
  `DIV/DIVU rs, rt` — on the low 32 bits: `lo = sx32(quotient)`, `hi = sx32(remainder)` (signed: truncation toward
  zero, remainder has the dividend's sign). **Divide by zero (UNVERIFIED, PCSX2-observed behaviour):**
  DIV: `lo = (rs32 < 0) ? 1 : -1`, `hi = sx32(rs32)`; DIVU: `lo = -1 (sx32 of 0xFFFFFFFF)`, `hi = sx32(rs32)`.
  DIV `0x80000000 / -1`: `lo = sx32(0x80000000)`, `hi = 0`.
  `MADD/MADDU rd, rs, rt`: `acc = (hi32:lo32) + product` (64-bit wrap), then lo/hi/rd as MULT. (R5900 has no DMULT/DDIV.)
- Loads/stores: `LB LBU LH LHU LW LWU LD SB SH SW SD`; misaligned address → `Trap(ADEL/ADES)`; LB/LH/LW sign-extend.
- Unaligned word access (never traps; `w` = aligned word at `ea & ~3`, `b = ea & 3`, little-endian):
  `LWL`: `sh = (3-b)*8; rt = sx32((rt32 & ((1<<sh)-1)) | (w << sh))`;
  `LWR`: `sh = b*8; m = (rt32 & ~(0xFFFFFFFF >> sh)) | (w >> sh)`; `b == 0` → `rt = sx32(m)`, else `rt[31:0] = m`,
  `rt[63:32]` unchanged (UNVERIFIED on hardware, PCSX2-observed); `SWL`: `w' = (w & ~(0xFFFFFFFF >> sh)) | (rt32 >> sh)`
  with `sh = (3-b)*8`; `SWR`: `w' = (w & ((1<<sh)-1)) | (rt32 << sh)` with `sh = b*8`.
  `LDL/LDR/SDL/SDR`: the same four formulas on the aligned doubleword (`ea & ~7`, `b = ea & 7`, `7-b`), 64-bit, no
  sign extension.
- `LQ/SQ` (0x1E/0x1F): 16 bytes at `(base + imm) & !15`, no trap; low half ↔ `rN`, upper half ↔ `rNh` (D30).
- `MFC0 rt, rd` (0x10, rs 0) `rt = sx32(c0r[rd])`; `MTC0 rt, rd` (rs 4) `c0r[rd] = rt[31:0]`; low 11 bits must be 0
  (else reserved: perf-counter/debug forms). COP0 registers are plain storage; Count does not advance (D31).
- `LWC1/SWC1` (0x31/0x39, aligned like LW/SW), `MFC1/MTC1` (COP1 rs 0/4): raw bit patterns in `f0..f31` (D34).
- MMI `MFHI1/MFLO1/MTHI1/MTLO1`, `PMFHL.LW/UW/LH`, `PMTHL.LW` on `hi1`/`lo1` (D36).
- `LQC2/SQC2` (0x36/0x3E, address & !15), `QMFC2/QMTC2` (COP2 rs 1/5, bit 0 = `.I`): `vf` halves, vf0 = (0,0,0,1.0) (D35).
- VU0 macro upper ops (COP2 with bit 25 set, D51): `V{ADD,SUB,MUL,MADD,MSUB}[A][bc|i|q]`, `VOPMULA/VOPMSUB` (.xyz
  only). Lanes via `ps2vu`/`ps2float`; dest mask x = bit 24 … w = bit 21; ACC forms write `vaccl/vacch`; i/q read
  `vu0i/vu0q`; all inputs read before the write. FMAC ops write MAC (`vu0mac`) + status (`vu0st`) (D54).
- VU0 macro part 2 (D54): `VMAX/VMINI[bc|i]`, `VMOVE VMR32 VABS VITOF{0,4,12,15} VFTOI{0,4,12,15}` (ft.dest = f(fs)),
  `VCLIPw.xyz` (`vu0clip`), `VDIV/VSQRT/VRSQRT` (Q + status I/D), `VWAITQ/VNOP` (no-ops), `VMTIR/VMFIR`,
  `VIADD/VISUB/VIAND/VIOR/VIADDI` on `vi1..vi15` (i16, vi0 = 0), `CFC2/CTC2` (COP2 rs 2/6, control register map in
  D54). `VCALLMS/VCALLMSR` and `CTC2 $vi31` → `Trap(VU)` (0x102): VU microprograms do not run yet.
- Branches (target = `pc + 4 + (sext(imm16) << 2)`): `BEQ BNE BLEZ BGTZ BLTZ BGEZ BLTZAL BGEZAL` + likely
  `BEQL BNEL BLEZL BGTZL BLTZL BGEZL BLTZALL BGEZALL` (compares on 64-bit values). AL variants link
  unconditionally (`r31 = pc + 8`). Jumps: `J JAL` (target = `(pc + 4) & 0xF0000000 | (index << 2)`),
  `JR rs` (target = low 32 bits of rs; a misaligned target only faults when fetched — for a lifted function that is
  simply an exit to that address), `JALR rd, rs` (rd = pc + 8; target read before the link write).
- Misc: `SYSCALL` → `Trap(SYSCALL)`, `BREAK` → `Trap(BREAK)`, `SYNC` = no-op, `PREF`/`CACHE` (opcodes 0x33/0x2F) and
  `EI`/`DI` (exact words 0x42000038/0x42000039) = no-op for now (D27), `TGE TGEU TLT TLTU TEQ TNE` and immediate
  forms → `Trap(TR)` when the condition holds; any other encoding → `Trap(RI)`.

## 5. Function discovery
Entries: ELF entry and function symbols (`STT_FUNC`); `jal` targets are NOT added by `discover` (the native build adds them, D24). Recursive descent following branches and fall-through;
`jal`/`jalr` are calls: the function continues after the delay slot (the callee is a separate function). A call in the
difftest model is an **exit**: the lifted function exits to the callee (`pc = target, npc = target + 4`) after linking —
the dispatcher/runtime handles returns later. `jr` = exit with a dynamic target (`jr ra` is the return). The delay slot
always belongs to the function of its branch. Budget-limit discovery like `crates/arch-toy/src/discover.rs`.

## 6. Lifter rules
- Each branch's delay slot is lifted **twice where needed**: once in the taken path, once in the not-taken path
  (likely: only taken). Evaluate the branch condition into a value before lifting the slot.
- Branch in a delay slot → block that materializes `pc/npc/ds` and `Trap(UNPREDICTABLE)`.
- Every trapping instruction: branch to a trap block that sets `pc = this insn`, `npc`, `ds` to the values the oracle would
  have before this instruction, then `Trap(code)` — no earlier writes of that instruction may happen.
- Every exit writes `pc`, `npc = pc + 4` and `ds = 0`.
- 32-bit ops: compute on `trunc` to i32, then `sext` to i64.

## 7. Corrections found while implementing the lifter (2026-12-01; these override §5/§6)
- A call (`jal`, `bltzal`, ...) whose target is **inside** the current function is lifted as a jump (the difftest
  oracle keeps stepping while pc is in the function), not as an exit.
- `jr`/`jalr`: the target may land inside the function; the lifter writes the target into `npc` before the delay slot
  (exactly the oracle's state) and dispatches with a binary search over the function's instruction addresses, falling
  back to an exit. Functions containing `jr`/`jalr` therefore get one IR block per instruction (until the IR has a
  switch/indirect-jump terminator).
- Exit state is `npc = pc + 4, ds = 0` **except** when a branch's delay slot lies outside the function (last word of a
  segment, or discovery budget hit): then the function exits with `ds = 1` and `npc` = target or slot + 4, as the oracle.
