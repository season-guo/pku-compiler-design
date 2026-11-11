use std::{collections::HashMap, io::Write};

use koopa::ir::{BinaryOp, Function, FunctionData, Program, Value, ValueKind, entities::ValueData};

use crate::risc::inst::{Inst, Register};

pub struct RiscVGenerator {
    pub func_name_map: HashMap<Function, String>,
    pub global_var_map: HashMap<Value, String>,
}

impl RiscVGenerator {
    pub fn new() -> Self {
        RiscVGenerator {
            func_name_map: HashMap::new(),
            global_var_map: HashMap::new(),
        }
    }
    pub fn koopa_to_risc(mut self: Self, program: Program, mut writer: impl Write) {
        let mut prefix = "  .data\n".to_owned();
        for var in program.inst_layout() {
            let var_data = program.borrow_value(*var);
            let var_name = var_data.name().as_ref().unwrap().trim_start_matches(['@', '%']).to_owned();
            self.global_var_map.insert(*var, var_name.clone());
            if let ValueKind::GlobalAlloc(alloc) = var_data.kind() {
                let init = alloc.init();
                let init_data = program.borrow_value(init);
                if let ValueKind::Integer(num) = init_data.kind() {
                    prefix += &format!("  .global {var_name}\n{var_name}:\n  .word {}\n", num.value());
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
        self.func_name_map = HashMap::from_iter(program
            .func_layout()
            .iter()
            .map(|func| (*func, program.func(*func).name().trim_start_matches(['@', '%']).to_owned()))
        );
        for func in program.func_layout() {
            let func_data = program.func(*func);
            if func_data.layout().entry_bb().is_some() {
                prefix += &self.koopa_function_to_risc(func_data);
            }
        }

        let _ = writer.write_all(prefix.as_bytes());
    }

    fn koopa_function_to_risc(self: &mut Self, function_data: &FunctionData) -> String {
        let mut prefix = format!("{}:\n", function_data.name().trim_start_matches(['@', '%']));
        let mut inst_space = 0i32;
        let mut ra_space_need = false;
        let mut max_fn_args = 0i32;
        // 不能把参靠寄存器，否则会出现内部 call 覆盖 a0 ~ a7
        // let mut value_map = HashMap::from_iter(
        //     function_data.params().iter().take(8).cloned().zip(Register::ARG_REGISTER)
        // );
        let mut value_map = HashMap::new();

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

        let space_need = inst_space + if ra_space_need {4} else {0} + (max_fn_args - 8).max(0) * 4;
        let space_need = (space_need + 15) & !15;
        if space_need != 0 {
            prefix += &Inst::Addi(Register::SP, Register::SP, -space_need).to_string();
            prefix += "\n";
        }
        let mut stack_offset = space_need - 4;

        if ra_space_need {
            prefix += &Inst::Sw(Register::RA, Register::SP, stack_offset).to_string();
            prefix += "\n";
            stack_offset -= 4;
        }
        let mut stack_map = HashMap::from_iter(
            function_data.params().iter().take(8).cloned().enumerate().map(|(idx, val)| {
                prefix += &Inst::Sw(Register::ARG_REGISTER[idx], Register::SP, stack_offset).to_string();
                prefix += "\n";
                stack_offset -= 4;
                (val, stack_offset + 4)
            })
        );
        stack_map.extend(
            function_data.params().iter().skip(8).cloned().enumerate().map(|(idx, val)| (val, space_need + (idx as i32 * 4)))
        );


        let mut first = true;
        for (bb, node) in function_data.layout().bbs() {
            if !first {
                prefix += function_data
                    .dfg()
                    .bb(*bb)
                    .name()
                    .as_ref()
                    .unwrap()
                    .trim_start_matches(['@', '%']);
                prefix += ":\n";
            }
            first = false;
            for (val, _) in node.insts() {
                prefix += &self
                    .koopa_inst_to_risc(function_data, val, &mut stack_offset, &mut stack_map, &mut false, space_need, &mut value_map)
                    .into_iter()
                    .map(|inst| inst.to_string())
                    .collect::<Vec<_>>()
                    .join("\n");
                prefix += "\n"; // 分开koopa指令方便看
            }
        }

        prefix
    }

    fn imm_to_register(
        self: &mut Self,
        val: &Value,
        val_data: &ValueData,
        can_use_x0: bool,
        other_register: Option<Register>,
        stack_map: &mut HashMap<Value, i32>,
        value_map: &mut HashMap<Value, Register>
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
        self: &mut Self,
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
        self: &mut Self,
        stack_offset: i32,
        arg_val: &Value,
        arg_val_data: &ValueData,
        stack_map: &mut HashMap<Value, i32>,
    ) -> Vec<Inst> {
        if let ValueKind::Integer(num) = arg_val_data.kind() {
            vec![Inst::Li(Register::T0, num.value()), Inst::Sw(Register::T0, Register::SP, stack_offset)]
        } else if let Some(offset) = stack_map.get(arg_val) {
            vec![Inst::Lw(Register::T0, Register::SP, *offset), Inst::Sw(Register::T0, Register::SP, stack_offset)]
        } else {
            panic!("tired")
        }  
    }

    fn koopa_inst_to_risc(
        self: &mut Self,
        function_data: &FunctionData,
        val: &Value,
        stack_offset: &mut i32,
        stack_map: &mut HashMap<Value, i32>,
        called_func: &mut bool,
        stack_space: i32,
        value_map: &mut HashMap<Value, Register>
    ) -> Vec<Inst> {
        let val_data = function_data.dfg().value(*val);
        match val_data.kind() {
            ValueKind::Integer(num) => vec![Inst::Int(num.value())],
            ValueKind::Return(ret) => {
                let asgn_inst = ret
                    .value()
                    .map(|val| {
                        let val_data = function_data.dfg().value(val);
                        if let ValueKind::Integer(num) = val_data.kind() {
                            Inst::Li(Register::A0, num.value())
                        } else if let Some(offset) = stack_map.get(&val) {
                            Inst::Lw(Register::A0, Register::SP, *offset)
                        } else {
                            Inst::Mv(Register::A0, *value_map.get(&val).unwrap())
                        }
                    })
                    .unwrap_or_else(|| Inst::Li(Register::A0, 0));

                let sp_add_insts = if stack_space == 0 {
                    vec![]
                } else {
                    vec![
                        Inst::Addi(Register::SP, Register::SP, stack_space),
                    ]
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
                let lhs_data = function_data.dfg().value(lhs);
                let rhs = bin.rhs();
                let rhs_data = function_data.dfg().value(rhs);
                let (mut asgn_inst1, rs1) =
                    self.imm_to_register(&lhs, lhs_data, true, None, stack_map, value_map);
                let (asgn_inst2, rs2) = self.imm_to_register(
                    &rhs,
                    rhs_data,
                    !(rs1 == Register::X0),
                    Some(rs1),
                    stack_map,
                    value_map,
                );
                let reuse_register = rs1.which_to_reuse(&rs2);
                value_map.insert(*val, reuse_register);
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
                    asgn_inst1.push(Inst::Sw(reuse_register, Register::SP, *stack_offset));
                    stack_map.insert(*val, *stack_offset);
                    *stack_offset -= 4;
                }
                asgn_inst1
            }
            ValueKind::Alloc(_) => vec![],
            ValueKind::Load(load) => {
                let src = load.src();
                if let Some(load_offset) = stack_map.get(&src) {
                    let load_to_rg = Inst::Lw(Register::T0, Register::SP, *load_offset);
                    let load_to_st = Inst::Sw(Register::T0, Register::SP, *stack_offset);

                    stack_map.insert(*val, *stack_offset);
                    *stack_offset -= 4;

                    vec![load_to_rg, load_to_st]
                } else {
                    let global_val_name = self.global_var_map.get(&src).unwrap().to_owned();
                    let load_addr_to_rg = Inst::La(Register::T0, global_val_name);
                    let load_to_rg = Inst::Lw(Register::T0, Register::T0, 0);
                    let load_to_st = Inst::Sw(Register::T0, Register::SP, *stack_offset);

                    stack_map.insert(*val, *stack_offset);
                    *stack_offset -= 4;

                    vec![load_addr_to_rg, load_to_rg, load_to_st]

                }
            }
            ValueKind::Store(store) => {
                let store_val = store.value();
                let store_val_data = function_data.dfg().value(store_val);
                let (mut store_insts, store_register) =
                    self.imm_to_register(&store_val, store_val_data, false, None, stack_map, value_map);

                let dest = store.dest();
                let insts = if let Some(offset) = stack_map.get(&dest) {
                    vec![Inst::Sw(store_register, Register::SP, *offset)]
                } else if let Some(name) = self.global_var_map.get(&dest) {
                    let rg = if store_register == Register::T0 {Register::T1} else {Register::T0};
                    let label_addr_load_inst = Inst::La(rg, name.clone());
                    vec![label_addr_load_inst, Inst::Sw(store_register, rg, 0)]
                } else {
                    stack_map.insert(dest, *stack_offset);
                    *stack_offset -= 4;
                    vec![Inst::Sw(store_register, Register::SP, *stack_offset + 4)]
                };

                store_insts.extend(insts);
                store_insts
            }
            ValueKind::Branch(br) => {
                let cond = br.cond();
                let cond_data = function_data.dfg().value(cond);
                let tb = br.true_bb();
                let fb = br.false_bb();
                let tb_name = function_data
                    .dfg()
                    .bb(tb)
                    .name()
                    .as_ref()
                    .unwrap()
                    .clone()
                    .trim_start_matches(['@', '%'])
                    .to_owned();
                let fb_name = function_data
                    .dfg()
                    .bb(fb)
                    .name()
                    .as_ref()
                    .unwrap()
                    .clone()
                    .trim_start_matches(['@', '%'])
                    .to_owned();
                let (mut insts, rg) =
                    self.imm_to_register(&cond, cond_data, false, None, stack_map, value_map);
                let jump_true_inst = Inst::BNez(rg, tb_name);
                let jump_false_inst = Inst::J(fb_name);
                insts.push(jump_true_inst);
                insts.push(jump_false_inst);
                insts
            }
            ValueKind::Jump(jp) => {
                let tar = jp.target();
                let tar_name = function_data
                    .dfg()
                    .bb(tar)
                    .name()
                    .as_ref()
                    .unwrap()
                    .clone()
                    .trim_start_matches(['@', '%'])
                    .to_owned();
                vec![Inst::J(tar_name)]
            }
            ValueKind::Call(call) => {
                *called_func = true;
                let args = call.args();
                let mut insts = vec![];
                let args_mv_register_insts = args
                    .iter()
                    .take(8)
                    .zip(Register::ARG_REGISTER)
                    .map(|(val, rg)| {
                        self.arg_to_register(rg, val, function_data.dfg().value(*val), stack_map, value_map)
                    });
                insts.extend(args_mv_register_insts);
                let args_mv_stack_insts = args
                    .iter()
                    .skip(8)
                    .enumerate()
                    .map(|(idx, val)| {
                        let val_data = function_data.dfg().value(*val);
                        self.arg_to_stack(idx as i32 * 4, val, val_data, stack_map)
                    });
                insts.extend(args_mv_stack_insts);
                insts.push(vec![Inst::Call(self.func_name_map.get(&call.callee()).unwrap().clone())]);
                insts.push(vec![Inst::Sw(Register::A0, Register::SP, *stack_offset)]);
                stack_map.insert(*val, *stack_offset);
                *stack_offset -= 4;
                insts.push(vec![Inst::Lw(Register::RA, Register::SP, stack_space - 4)]);
                insts.into_iter().flatten().collect()
            }
            _ => unreachable!(),
        }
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
