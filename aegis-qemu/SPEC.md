# AEGIS-QEMU — contrato común (100% nuestro, sin KVM, sin código QEMU)
Proyecto Rust sin dependencias externas. No editar archivos ajenos: cada subagente tiene UN archivo (o carpeta) asignado. El coordinador integra src/lib.rs y src/main.rs.
## ISA (encoding heredado AEGIS-V: opcode[31:24] rd[23:19] rs1[18:14] rs2[13:9] imm9[8:0] con signo)
Opcodes: Nop 00, Add 01, Sub 02, Mul 03, DivU 04, Addi 05, And 06, Or 07, Xor 08, Sll 09, Srl 0A, Slt 0B, Load64 10, Store64 11, Load8 12, Store8 13, Jmp 20, Jz 21, Jnz 22, Jal 23 (rd=pc+1, pc=pc+1+imm), JmpReg 24 (pc=regs[rs1]), Ecall 30 (imm=nº syscall), Halt FF.
Semántica: r0 siempre 0 (escrituras ignoradas). Load64/Store64: addr=regs[rs1]+imm, 8 bytes LE, alineación no exigida, fuera de rango = fault. Load8/Store8 igual 1 byte. Sll/Srl: desplazamiento regs[rs2]&63. Slt: rd=(regs[rs1]<regs[rs2]) unsigned. DivU por cero = fault.
Ecall imm: 1=putc(byte en r11), 2=getc(->r10, -1=u64::MAX si no hay), 3=exit(código r11), 4=ticks(->r10), 5=puts(ptr r11, len r12). Otros = fault.
## APIs exactas
- isa.rs: pub type Word=u32; pub enum Opcode{...} repr u8, TryFrom<u8>; pub struct Decoded{opcode,rd,rs1,rs2,imm:i16}; pub fn decode(Word)->Result<Decoded,DecodeError>; pub fn encode(Opcode,u8,u8,u8,i16)->Option<Word>;
- verifier.rs: pub enum VerifyError{Empty,Decode{index},UnusedFields{index},BranchOutOfBounds{index,target:i64}}; pub fn verify(&[Word])->Result<Vec<Decoded>,VerifyError>; pub fn verify_only(&[Word])->Result<(),VerifyError>;
- caps.rs: pub struct CapabilityTable{..} new(), issue(base:u64,len:u64,read:bool,write:bool)->u64(handle), check(handle:u64,addr:u64,len:u64,write:bool)->bool, revoke(handle:u64), revoke_all()
- memory.rs: pub struct GuestMemory{pub data:Vec<u8>} new(len), load64(addr:u64)->Option<u64>, store64(addr:u64,v:u64)->bool, load8/store8 análogos, len()
- uart.rs: pub struct Uart{pub output:Vec<u8>, input:VecDeque<u8>} new(), push_input(&[u8]), putc(u8), getc()->Option<u8>, take_output()->Vec<u8>
- timer.rs: pub struct Timer{pub ticks:u64} new(), tick(n:u64), read()->u64
- devices.rs: pub struct Devices{pub uart:Uart,pub timer:Timer} new(), ecall(&mut self, code:i16, regs:&mut [u64;32])->Result<bool,String> (Ok(true)=exit)
- interp.rs: pub enum Outcome{Halted,Exited(u64),StepLimit,Fault(String)}; pub struct Vm{pub regs:[u64;32],pub pc:usize,pub mem:GuestMemory,pub devices:Devices,pub program:Vec<Word>,pub steps:u64} Vm::new(program:Vec<Word>,mem_bytes:usize)->Result<Vm,String> (verifica y copia programa a memoria guest en offset 0), run(&mut self,max_steps:u64)->Outcome, step(&mut self)->Option<Outcome>
- threaded.rs: pub fn run_fast(program:&[Word],mem_bytes:usize,max_steps:u64)->Result<([u64;32],u64),String> predecodificado, sin UART (Ecall=Halt/fault documentado), para benchmark
- jit_x86.rs / jit_aarch64.rs: pub struct JitProgram{..} pub fn compile(program:&[Word])->Option<JitProgram>; impl JitProgram{pub fn run(&self,regs:&mut [u64;32],mem:&mut [u8],max_steps:u64)->Result<u64,String>} devuelve pasos; None/Err si opcode no soportado (Ecall incluido). Memoria ejecutable propia vía mmap syscall directa, sin crates.
- loader.rs: pub fn load_words(bytes:&[u8])->Result<Vec<Word>,String> (LE), pub fn words_to_bytes(&[Word])->Vec<u8>
- assembler.rs: pub fn assemble(src:&str)->Result<Vec<Word>,String>; sintaxis: etiquetas `label:`, comentarios `#` o `;`, regs r0..r31, instrucciones en minúscula (add rd, rs1, rs2 / addi rd, rs1, imm / load64 rd, imm(rs1) / store64 rs2?, ver nota / jmp label / jz rs1, label / jnz / jal rd, label / jmpreg rs1 / ecall imm / halt / nop), pseudo: li rd, imm32, mv rd, rs, j label, ret (=jmpreg r31), .asciz "texto", .ascii, .align. NOTA store: store64 rsrc, imm(rbase) codifica rd=rsrc? Definición: Store64 rd=campo con registro valor, rs1=base. Load64 rd=destino, rs1=base. Store8 igual.
- lang.rs: pub fn compile(src:&str)->Result<Vec<Word>,String>; lenguaje "AegisLang": let x = expr; x = expr; while expr { } if expr { } else { } print(expr); putc(expr); return expr; expresiones + - * / %? (sin % si no hay opcode: emular o error), comparaciones < == !=, variables en registros, enteros i64. Debe generar bytecode verificado y terminar en halt, print imprime entero decimal + \n vía putc ecall... (print puede usar rutina emitida).
- guest.rs: pub fn shell_program()->Vec<Word> (ensambla guest/shell.aegis con include_str!) y pub const SHELL_ASM:&str
- bench.rs: pub fn loop_program(iterations:u32)->Vec<Word> bucle suma, pub fn fib_program(n:u32)->Vec<Word>
## Reglas
Sin dependencias externas en Cargo.toml. Sin KVM. Tests unitarios dentro del propio archivo #[cfg(test)] cuando aplique. Código debe compilar con rustc edición 2021. No tocar ~/workspace/projects/AEGIS-V ni AEGIS-OS. No push.
