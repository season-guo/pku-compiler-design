#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Register {
    X0, //恒为0的寄存器
    T0,
    T1,
    T2,
    T3,
    T4,
    T5,
    T6, //临时寄存器
    A0, //函数返回值
    A1,
    A2,
    A3,
    A4,
    A5,
    A6,
    A7,
    SP, //栈指针
    RA, // 返回地址
}

#[derive(Debug)]
pub enum Inst {
    //这不是个指令，只是用来兼容ValueKind
    Int(i32),
    Li(Register, i32),
    Mv(Register, Register),
    Seqz(Register, Register),
    SNez(Register, Register),
    Add(Register, Register, Register),
    Sub(Register, Register, Register),
    Mul(Register, Register, Register),
    Div(Register, Register, Register),
    Rem(Register, Register, Register),
    Or(Register, Register, Register),
    And(Register, Register, Register),
    SLt(Register, Register, Register),
    SGt(Register, Register, Register),
    Xor(Register, Register, Register),
    Lw(Register, Register, i32),
    Sw(Register, Register, i32),
    Addi(Register, Register, i32),
    BNez(Register, String),
    La(Register, String),
    J(String),
    Call(String),
    Ret,
}

impl std::fmt::Display for Register {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            Self::X0 => "x0",
            Self::T0 => "t0",
            Self::T1 => "t1",
            Self::T2 => "t2",
            Self::T3 => "t3",
            Self::T4 => "t4",
            Self::T5 => "t5",
            Self::T6 => "t6",
            Self::A0 => "a0",
            Self::A1 => "a1",
            Self::A2 => "a2",
            Self::A3 => "a3",
            Self::A4 => "a4",
            Self::A5 => "a5",
            Self::A6 => "a6",
            Self::A7 => "a7",
            Self::SP => "sp",
            Self::RA => "ra",
        };
        f.write_str(s)
    }
}

impl Register {
    pub const TEMP_REGISTER: [Self; 7] = [
        Self::T0,
        Self::T1,
        Self::T2,
        Self::T3,
        Self::T4,
        Self::T5,
        Self::T6,
    ];
    pub fn is_temp(&self) -> bool {
        Self::TEMP_REGISTER.contains(self)
    }

    pub const ARG_REGISTER: [Self; 8] = [
        Self::A0,
        Self::A1,
        Self::A2,
        Self::A3,
        Self::A4,
        Self::A5,
        Self::A6,
        Self::A7,
    ];

    pub fn which_to_reuse(&self, other: &Self) -> Self {
        if !self.is_temp() { *other } else { *self }
    }
}

// RISC-V I/S 型指令的立即数范围: 12 位有符号
fn imm12_fits(imm: i32) -> bool {
    (-2048..=2047).contains(&imm)
}

impl std::fmt::Display for Inst {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            Self::Int(num) => num.to_string(),
            Self::Li(rd, imm) => format!("  li {}, {imm}", rd),
            Self::Mv(rd, rs) => format!("  mv {}, {}", rd, rs),
            Self::Add(rd, rs1, rs2) => format!("  add {}, {}, {}", rd, rs1, rs2),
            Self::Sub(rd, rs1, rs2) => format!("  sub {}, {}, {}", rd, rs1, rs2),
            Self::Mul(rd, rs1, rs2) => format!("  mul {}, {}, {}", rd, rs1, rs2),
            Self::Div(rd, rs1, rs2) => format!("  div {}, {}, {}", rd, rs1, rs2),
            Self::Rem(rd, rs1, rs2) => format!("  rem {}, {}, {}", rd, rs1, rs2),
            Self::Or(rd, rs1, rs2) => format!("  or {}, {}, {}", rd, rs1, rs2),
            Self::And(rd, rs1, rs2) => format!("  and {}, {}, {}", rd, rs1, rs2),
            Self::SLt(rd, rs1, rs2) => format!("  slt {}, {}, {}", rd, rs1, rs2),
            Self::SGt(rd, rs1, rs2) => format!("  sgt {}, {}, {}", rd, rs1, rs2),
            Self::Xor(rd, rs1, rs2) => format!("  xor {}, {}, {}", rd, rs1, rs2),
            Self::Seqz(rd, rs) => format!("  seqz {}, {}", rd, rs),
            Self::SNez(rd, rs) => format!("  snez {}, {}", rd, rs),
            // lw/sw/addi 的立即数只有 12 位有符号 [-2048, 2047];
            // 超出范围时先用 t6 把大偏移算进寄存器, 再按 0(reg) 寻址.
            // 这是临时补丁，后面要迁出Display
            Self::Lw(rs, rd, imm) if !imm12_fits(*imm) => {
                format!("  li t6, {imm}\n  add t6, {rd}, t6\n  lw {rs}, 0(t6)")
            }
            Self::Lw(rs, rd, imm) => format!("  lw {rs}, {imm}({rd})"),
            Self::Sw(rs2, rs1, imm) if !imm12_fits(*imm) => {
                format!("  li t6, {imm}\n  add t6, {rs1}, t6\n  sw {rs2}, 0(t6)")
            }
            Self::Sw(rs2, rs1, imm) => format!("  sw {rs2}, {imm}({rs1})"),
            Self::Addi(rd, rs, imm) if !imm12_fits(*imm) => {
                format!("  li t6, {imm}\n  add {rd}, {rs}, t6")
            }
            Self::Addi(rd, rs, imm) => format!("  addi {rd}, {rs}, {imm}"),
            Self::BNez(rs, label) => format!("  bnez {rs}, {label}"),
            Self::La(rd, label) => format!("  la {rd}, {label}"),
            Self::J(label) => format!("  j {label}"),
            Self::Call(label) => format!("  call {label}"),
            Self::Ret => "  ret".to_string(),
        } + "\n";

        f.write_str(&s)
    }
}
