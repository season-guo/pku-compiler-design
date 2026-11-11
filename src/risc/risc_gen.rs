use std::{collections::HashMap, io::Write};

use koopa::ir::{
    BasicBlock, BinaryOp, Function, FunctionData, Program, Value, ValueKind, entities::ValueData,
};

use crate::risc::inst::{Inst, Register};

struct FunctionContext<'a> {
    function_data: &'a FunctionData,
    stack_map: HashMap<Value, i32>,
    value_map: HashMap<Value, Register>
}

pub struct RiscVGenerator {
    pub func_name_map: HashMap<Function, String>,
    pub global_var_map: HashMap<Value, String>,
}

impl Default for RiscVGenerator {
    fn default() -> Self {
        Self::new()
    }
}

impl RiscVGenerator {
    const TRIM_START_PAT: [char; 2] = ['@', '%'];

    pub fn new() -> Self {
        RiscVGenerator {
            func_name_map: HashMap::new(),
            global_var_map: HashMap::new(),
        }
    }

    fn bb_name(function_data: &FunctionData, bb: BasicBlock) -> String {
        function_data
            .dfg()
            .bb(bb)
            .name()
            .as_ref()
            .unwrap()
            .clone()
            .trim_start_matches(Self::TRIM_START_PAT)
            .to_owned()
    }

    pub fn koopa_to_risc(mut self, program: Program, mut writer: impl Write) {
        let mut prefix = "  .data\n".to_owned();
        for var in program.inst_layout() {
            let var_data = program.borrow_value(*var);
            let var_name = var_data
                .name()
                .as_ref()
                .unwrap()
                .trim_start_matches(['@', '%'])
                .to_owned();
            self.global_var_map.insert(*var, var_name.clone());
            if let ValueKind::GlobalAlloc(alloc) = var_data.kind() {
                let init = alloc.init();
                let init_data = program.borrow_value(init);
                if let ValueKind::Integer(num) = init_data.kind() {
                    prefix += &format!(
                        "  .global {var_name}\n{var_name}:\n  .word {}\n",
                        num.value()
                    );
                } else if let ValueKind::ZeroInit(_) = init_data.kind() {
                    prefix += &format!("  .global {var_name}\n{var_name}:\n  .zero 4\n");
                } else {
                    panic!("you mean in global alloc is {:#?}", init_data);
                }
            } else {
                panic!("you mean: {:#?}", var_data);
            }
        }

        prefix += " .text\n .global main\n";
        self.func_name_map = HashMap::from_iter(program.func_layout().iter().map(|func| {
            (
                *func,
                program
                    .func(*func)
                    .name()
                    .trim_start_matches(['@', '%'])
                    .to_owned(),
            )
        }));
        for func in program.func_layout() {
            let func_data = program.func(*func);
            if func_data.layout().entry_bb().is_some() {
                prefix += &self.koopa_function_to_risc(func_data);
            }
        }

        let _ = writer.write_all(prefix.as_bytes());
    }

    fn koopa_function_to_risc(&mut self, function_data: &FunctionData) -> String {
        let mut prefix = format!("{}:\n", function_data.name().trim_start_matches(['@', '%']));
        let mut inst_space = 0i32;
        let mut ra_space_need = false;
        let mut max_fn_args = 0i32;

        for (_, node) in function_data.layout().bbs() {
            for (val, _) in node.insts() {
                let val_data = function_data.dfg().value(*val);
                if matches!(val_data.kind(), ValueKind::Alloc(_)) || !val_data.ty().is_unit() {
                    inst_space += 4;
                }
                if let ValueKind::Call(call) = val_data.kind() {
                    ra_space_need = true;
                    max_fn_args = max_fn_args.max(call.args().len() as i32);
                }
            }
        }

        let space_need =
            inst_space + if ra_space_need { 4 } else { 0 } + (max_fn_args - 8).max(0) * 4;
        let space_need = (space_need + 15) & !15;
        if space_need != 0 {
            prefix += &Inst::Addi(Register::SP, Register::SP, -space_need).to_string();
        }
        let mut stack_offset = space_need - 4;

        if ra_space_need {
            prefix += &Inst::Sw(Register::RA, Register::SP, stack_offset).to_string();
            stack_offset -= 4;
        }
        let mut stack_map = HashMap::from_iter(
            function_data
                .params()
                .iter()
                .take(8)
                .cloned()
                .enumerate()
                .map(|(idx, val)| {
                    prefix += &Inst::Sw(Register::ARG_REGISTER[idx], Register::SP, stack_offset)
                        .to_string();
                    stack_offset -= 4;
                    (val, stack_offset + 4)
                }),
        );
        stack_map.extend(
            function_data
                .params()
                .iter()
                .skip(8)
                .cloned()
                .enumerate()
                .map(|(idx, val)| (val, space_need + (idx as i32 * 4))),
        );

        let mut ctx = FunctionContext {
            function_data,
            stack_map,
            value_map: HashMap::new(),
        };
        let mut first = true;
        for (bb, node) in ctx.function_data.layout().bbs() {
            if !first {
                prefix += &Self::bb_name(ctx.function_data, *bb);
                prefix += ":\n";
            }
            first = false;
            for (val, _) in node.insts() {
                let (insts, stack_used) = &self.koopa_inst_to_risc(
                    &mut ctx,
                    val,
                    stack_offset,
                    &mut false,
                    space_need,
                );
                prefix += &insts
                    .iter()
                    .map(|inst| inst.to_string())
                    .collect::<String>();
                prefix += "\n"; // 分开koopa指令方便看

                if *stack_used {
                   stack_offset -= 4; 
                }
            }
        }

        prefix
    }

    fn imm_to_register(
        &mut self,
        val: &Value,
        val_data: &ValueData,
        can_use_x0: bool,
        other_register: Option<Register>,
        stack_map: &mut HashMap<Value, i32>,
        value_map: &mut HashMap<Value, Register>,
    ) -> (Vec<Inst>, Register) {
        if let ValueKind::Integer(num) = val_data.kind() {
            if num.value() == 0 && can_use_x0 {
                return (vec![], Register::X0);
            }

            let register = if other_register == Some(Register::T0) {
                Register::T1
            } else {
                Register::T0
            };
            value_map.insert(*val, register);
            (vec![Inst::Li(register, num.value())], register)
        } else if let Some(offset) = stack_map.get(val) {
            let register = if other_register == Some(Register::T0) {
                Register::T1
            } else {
                Register::T0
            };
            (vec![Inst::Lw(register, Register::SP, *offset)], register)
        } else {
            (vec![], *value_map.get(val).unwrap())
        }
    }

    fn arg_to_register(
        &mut self,
        arg_register: Register,
        arg_val: &Value,
        arg_val_data: &ValueData,
        stack_map: &mut HashMap<Value, i32>,
        value_map: &mut HashMap<Value, Register>,
    ) -> Vec<Inst> {
        if let ValueKind::Integer(num) = arg_val_data.kind() {
            value_map.insert(*arg_val, arg_register);
            vec![Inst::Li(arg_register, num.value())]
        } else if let Some(offset) = stack_map.get(arg_val) {
            vec![Inst::Lw(arg_register, Register::SP, *offset)]
        } else {
            panic!("arg_to_register faield, data: {:#?}", arg_val_data);
        }
    }

    fn arg_to_stack(
        &mut self,
        stack_offset: i32,
        arg_val: &Value,
        arg_val_data: &ValueData,
        stack_map: &mut HashMap<Value, i32>,
    ) -> Vec<Inst> {
        if let ValueKind::Integer(num) = arg_val_data.kind() {
            vec![
                Inst::Li(Register::T0, num.value()),
                Inst::Sw(Register::T0, Register::SP, stack_offset),
            ]
        } else if let Some(offset) = stack_map.get(arg_val) {
            vec![
                Inst::Lw(Register::T0, Register::SP, *offset),
                Inst::Sw(Register::T0, Register::SP, stack_offset),
            ]
        } else {
            panic!("tired")
        }
    }

    fn store_val_to_stack(
        rg: Register,
        val: Value,
        stack_offset: i32,
        stack_map: &mut HashMap<Value, i32>,
    ) -> Inst {
        stack_map.insert(val, stack_offset);
        Inst::Sw(rg, Register::SP, stack_offset)
    }

    fn koopa_inst_to_risc(
        &mut self,
        ctx: &mut FunctionContext,
        val: &Value,
        stack_offset: i32,
        called_func: &mut bool,
        stack_space: i32,
    ) -> (Vec<Inst>, bool) {
        let val_data = ctx.function_data.dfg().value(*val);
        let mut stack_used = false;
        let insts = match val_data.kind() {
            ValueKind::Integer(num) => vec![Inst::Int(num.value())],
            ValueKind::Return(ret) => {
                let asgn_inst = ret
                    .value()
                    .map(|val| {
                        let val_data = ctx.function_data.dfg().value(val);
                        if let ValueKind::Integer(num) = val_data.kind() {
                            Inst::Li(Register::A0, num.value())
                        } else if let Some(offset) = ctx.stack_map.get(&val) {
                            Inst::Lw(Register::A0, Register::SP, *offset)
                        } else {
                            Inst::Mv(Register::A0, *ctx.value_map.get(&val).unwrap())
                        }
                    })
                    .unwrap_or_else(|| Inst::Li(Register::A0, 0));

                let sp_add_insts = if stack_space == 0 {
                    vec![]
                } else {
                    vec![Inst::Addi(Register::SP, Register::SP, stack_space)]
                };

                let retrive_ra_insts = if *called_func {
                    vec![Inst::Lw(Register::RA, Register::SP, stack_space - 4)]
                } else {
                    vec![]
                };

                let mut asgn_insts = vec![asgn_inst];
                asgn_insts.extend(sp_add_insts);
                asgn_insts.extend(retrive_ra_insts);
                asgn_insts.push(Inst::Ret);

                asgn_insts
            }
            ValueKind::Binary(bin) => {
                let lhs = bin.lhs();
                let lhs_data = ctx.function_data.dfg().value(lhs);
                let rhs = bin.rhs();
                let rhs_data = ctx.function_data.dfg().value(rhs);
                let (mut asgn_inst1, rs1) =
                    self.imm_to_register(&lhs, lhs_data, true, None, &mut ctx.stack_map, &mut ctx.value_map);
                let (asgn_inst2, rs2) = self.imm_to_register(
                    &rhs,
                    rhs_data,
                    !(rs1 == Register::X0),
                    Some(rs1),
                    &mut ctx.stack_map,
                    &mut ctx.value_map,
                );
                let reuse_register = rs1.which_to_reuse(&rs2);
                ctx.value_map.insert(*val, reuse_register);
                asgn_inst1.extend(asgn_inst2);
                let cacul_insts = match bin.op() {
                    BinaryOp::Eq => {
                        vec![
                            Inst::Xor(reuse_register, rs1, rs2),
                            Inst::Seqz(reuse_register, reuse_register),
                        ]
                    }
                    BinaryOp::Add => {
                        vec![Inst::Add(reuse_register, rs1, rs2)]
                    }
                    BinaryOp::Sub => {
                        vec![Inst::Sub(reuse_register, rs1, rs2)]
                    }
                    BinaryOp::Mul => {
                        vec![Inst::Mul(reuse_register, rs1, rs2)]
                    }
                    BinaryOp::Div => {
                        vec![Inst::Div(reuse_register, rs1, rs2)]
                    }
                    BinaryOp::Mod => {
                        vec![Inst::Rem(reuse_register, rs1, rs2)]
                    }
                    BinaryOp::Or => {
                        vec![Inst::Or(reuse_register, rs1, rs2)]
                    }
                    BinaryOp::And => {
                        vec![Inst::And(reuse_register, rs1, rs2)]
                    }
                    BinaryOp::NotEq => {
                        vec![
                            Inst::Xor(reuse_register, rs1, rs2),
                            Inst::SNez(reuse_register, reuse_register),
                        ]
                    }
                    BinaryOp::Lt => {
                        vec![Inst::SLt(reuse_register, rs1, rs2)]
                    }
                    BinaryOp::Le => {
                        vec![
                            Inst::SGt(reuse_register, rs1, rs2),
                            Inst::Seqz(reuse_register, reuse_register),
                        ]
                    }
                    BinaryOp::Gt => {
                        vec![Inst::SGt(reuse_register, rs1, rs2)]
                    }
                    BinaryOp::Ge => {
                        vec![
                            Inst::SLt(reuse_register, rs1, rs2),
                            Inst::Seqz(reuse_register, reuse_register),
                        ]
                    }
                    _ => unreachable!(),
                };

                asgn_inst1.extend(cacul_insts);
                if !val_data.ty().is_unit() {
                    asgn_inst1.push(Self::store_val_to_stack(
                        reuse_register,
                        *val,
                        stack_offset,
                        &mut ctx.stack_map,
                    ));
                    stack_used = true
                }
                asgn_inst1
            }
            ValueKind::Alloc(_) => vec![],
            ValueKind::Load(load) => {
                let src = load.src();
                let mut insts = if let Some(load_offset) = ctx.stack_map.get(&src) {
                    let load_to_rg = Inst::Lw(Register::T0, Register::SP, *load_offset);
                    vec![load_to_rg]
                } else {
                    let global_val_name = self.global_var_map.get(&src).unwrap().to_owned();
                    let load_addr_to_rg = Inst::La(Register::T0, global_val_name);
                    let load_to_rg = Inst::Lw(Register::T0, Register::T0, 0);
                    vec![load_addr_to_rg, load_to_rg]
                };

                insts.push(Self::store_val_to_stack(
                    Register::T0,
                    *val,
                    stack_offset,
                    &mut ctx.stack_map,
                ));
                stack_used = true;
                insts
            }
            ValueKind::Store(store) => {
                let store_val = store.value();
                let store_val_data = ctx.function_data.dfg().value(store_val);
                let (store_insts, store_register) = self.imm_to_register(
                    &store_val,
                    store_val_data,
                    false,
                    None,
                    &mut ctx.stack_map,
                    &mut ctx.value_map,
                );

                let dest = store.dest();
                let insts = if let Some(offset) = ctx.stack_map.get(&dest) {
                    vec![Inst::Sw(store_register, Register::SP, *offset)]
                } else if let Some(name) = self.global_var_map.get(&dest) {
                    let rg = if store_register == Register::T0 {
                        Register::T1
                    } else {
                        Register::T0
                    };
                    let label_addr_load_inst = Inst::La(rg, name.clone());
                    vec![label_addr_load_inst, Inst::Sw(store_register, rg, 0)]
                } else {
                    stack_used = true;
                    vec![Self::store_val_to_stack(
                        store_register,
                        dest,
                        stack_offset,
                        &mut ctx.stack_map,
                    )]
                };

                vec![store_insts, insts].into_iter().flatten().collect()
            }
            ValueKind::Branch(br) => {
                let cond = br.cond();
                let cond_data = ctx.function_data.dfg().value(cond);
                let tb_name = Self::bb_name(ctx.function_data, br.true_bb());
                let fb_name = Self::bb_name(ctx.function_data, br.false_bb());
                let (insts, rg) =
                    self.imm_to_register(&cond, cond_data, false, None, &mut ctx.stack_map, &mut ctx.value_map);
                vec![insts, vec![Inst::BNez(rg, tb_name), Inst::J(fb_name)]]
                    .into_iter()
                    .flatten()
                    .collect()
            }
            ValueKind::Jump(jp) => vec![Inst::J(Self::bb_name(ctx.function_data, jp.target()))],
            ValueKind::Call(call) => {
                *called_func = true;
                let args = call.args();
                let mut insts = vec![];
                let args_mv_register_insts = args
                    .iter()
                    .take(8)
                    .zip(Register::ARG_REGISTER)
                    .flat_map(|(val, rg)| {
                        self.arg_to_register(
                            rg,
                            val,
                            ctx.function_data.dfg().value(*val),
                            &mut ctx.stack_map,
                            &mut ctx.value_map,
                        )
                    });
                insts.extend(args_mv_register_insts);
                let args_mv_stack_insts = args
                    .iter()
                    .skip(8)
                    .enumerate()
                    .flat_map(|(idx, val)| {
                        let val_data = ctx.function_data.dfg().value(*val);
                        self.arg_to_stack(idx as i32 * 4, val, val_data, &mut ctx.stack_map)
                    });
                insts.extend(args_mv_stack_insts);
                insts.push(Inst::Call(
                    self.func_name_map.get(&call.callee()).unwrap().clone(),
                ));
                stack_used = true;
                insts.push(Self::store_val_to_stack(
                    Register::A0,
                    *val,
                    stack_offset,
                    &mut ctx.stack_map,
                ));
                insts.push(Inst::Lw(Register::RA, Register::SP, stack_space - 4));
                insts
            }
            _ => unreachable!(),
        };
        (insts, stack_used)
    }
}

#[cfg(test)]
mod tests {
    use crate::{Mode, koopa::koopa_gen::KoopaGenerator, sysy};
    use std::fs::read_to_string;
    #[test]
    fn aexp_sysy_2_riscv() {
        let input = read_to_string("test/lv8/10_complex.c").unwrap();
        let ast = sysy::CompUnitParser::new().parse(&input).unwrap();
        let mode = Mode::RiscV;
        mode.handle(KoopaGenerator::new().build_program_from_compunit(ast), None);
    }
}
