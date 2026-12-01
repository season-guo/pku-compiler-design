use std::{collections::HashMap, io::Write};

use koopa::ir::{
    BasicBlock, BinaryOp, Function, FunctionData, Program, Type, TypeKind, Value, ValueKind,
    entities::ValueData,
};

use crate::risc::inst::{Inst, Register};

struct FunctionContext<'a> {
    function_data: &'a FunctionData,
    stack_map: HashMap<Value, i32>,
    value_map: HashMap<Value, Register>,
}

pub struct RiscVGenerator {
    pub func_name_map: HashMap<Function, String>,
    pub global_var_map: HashMap<Value, String>,
    pub global_ty_map: HashMap<Value, Type>,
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
            global_ty_map: HashMap::new(),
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

    pub fn handle_init_data(init_data: &ValueData, var_name: String, program: &Program) -> String {
        let mut res = "".to_owned();
        match init_data.kind() {
            ValueKind::Aggregate(aggregate) => {
                for val in aggregate.elems() {
                    let val_data = program.borrow_value(*val);
                    res += &Self::handle_init_data(&val_data, var_name.clone(), program);
                }
            }
            ValueKind::Integer(num) => {
                res += &format!("  .word {}\n", num.value());
            }
            ValueKind::ZeroInit(_) => {
                res += &format!("  .zero {}\n", init_data.ty().size());
            }
            _ => panic!("you mean in global alloc is {:#?}", init_data),
        }
        res
    }

    pub fn koopa_to_risc(mut self, program: Program, mut writer: impl Write) {
        let mut prefix = "  .data\n".to_owned();
        for var in program.inst_layout() {
            let var_data = program.borrow_value(*var);
            self.global_ty_map.insert(*var, var_data.ty().clone());
            let var_name = var_data
                .name()
                .as_ref()
                .unwrap()
                .trim_start_matches(['@', '%'])
                .to_owned();
            self.global_var_map.insert(*var, var_name.clone());
            if let ValueKind::GlobalAlloc(alloc) = var_data.kind() {
                let init_data = alloc.init();
                prefix += &format!("  .global {var_name}\n{var_name}:\n");
                let init_data = &program.borrow_value(init_data);
                prefix += &Self::handle_init_data(init_data, var_name, &program);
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
                if matches!(val_data.kind(), ValueKind::Alloc(_)) {
                    if let TypeKind::Pointer(ptr) = val_data.ty().kind() {
                        inst_space += ptr.size() as i32;
                    } else {
                        inst_space += 4;
                    }
                } else if !val_data.ty().is_unit() {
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
                let (insts, stack_used) =
                    &self.koopa_inst_to_risc(&mut ctx, val, stack_offset, &mut false, space_need);
                prefix += &insts
                    .iter()
                    .map(|inst| inst.to_string())
                    .collect::<String>();
                prefix += "\n"; // 分开koopa指令方便看

                stack_offset -= stack_used;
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
        stack_map: &HashMap<Value, i32>,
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

    /// 栈槽里存的是"地址"还是"值本身":
    /// GEP 结果、指针类型的形参(数组形参)存的都是地址;
    /// Alloc 的槽是对象存储本身, 标量/中间值的槽是值本身.
    fn slot_holds_addr(function_data: &FunctionData, val: Value) -> bool {
        let data = function_data.dfg().value(val);
        match data.kind() {
            ValueKind::GetElemPtr(_) | ValueKind::GetPtr(_) => true,
            ValueKind::FuncArgRef(_) | ValueKind::Load(_) => {
                matches!(data.ty().kind(), TypeKind::Pointer(_))
            }
            _ => false,
        }
    }

    fn koopa_inst_to_risc(
        &mut self,
        ctx: &mut FunctionContext,
        val: &Value,
        stack_offset: i32,
        called_func: &mut bool,
        stack_space: i32,
    ) -> (Vec<Inst>, i32) {
        let val_data = ctx.function_data.dfg().value(*val);
        let mut stack_used = 0;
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
                let (mut asgn_inst1, rs1) = self.imm_to_register(
                    &lhs,
                    lhs_data,
                    true,
                    None,
                    &ctx.stack_map,
                    &mut ctx.value_map,
                );
                let (asgn_inst2, rs2) = self.imm_to_register(
                    &rhs,
                    rhs_data,
                    !(rs1 == Register::X0),
                    Some(rs1),
                    &ctx.stack_map,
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
                    stack_used = 4
                }
                asgn_inst1
            }
            ValueKind::Alloc(_) => {
                let alloc_data = ctx.function_data.dfg().value(*val);
                if let TypeKind::Pointer(ptr) = alloc_data.ty().kind()
                    && let TypeKind::Array(_, _) = ptr.kind()
                {
                    let size = ptr.size() as i32;
                    stack_used = ptr.size();
                    // 数组块的高端对齐当前栈顶: [stack_offset + 4 - size, stack_offset + 4)
                    // 调用方随后把 stack_offset 减去 size, 下一个槽正好从数组低端 - 4 开始
                    ctx.stack_map.insert(*val, stack_offset + 4 - size);
                }

                vec![]
            }
            ValueKind::Load(load) => {
                let src = load.src();
                let mut insts = if let Some(load_offset) = ctx.stack_map.get(&src) {
                    let load_to_rg = Inst::Lw(Register::T0, Register::SP, *load_offset);
                    if Self::slot_holds_addr(ctx.function_data, src) {
                        let load_again = Inst::Lw(Register::T0, Register::T0, 0);
                        vec![load_to_rg, load_again]
                    } else {
                        vec![load_to_rg]
                    }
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
                stack_used = 4;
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
                    &ctx.stack_map,
                    &mut ctx.value_map,
                );

                let dest = store.dest();
                let insts = if let Some(offset) = ctx.stack_map.get(&dest) {
                    if Self::slot_holds_addr(ctx.function_data, dest) {
                        // 拿个不会被用的 T5
                        vec![
                            Inst::Lw(Register::T5, Register::SP, *offset),
                            Inst::Sw(store_register, Register::T5, 0),
                        ]
                    } else {
                        vec![Inst::Sw(store_register, Register::SP, *offset)]
                    }
                } else if let Some(name) = self.global_var_map.get(&dest) {
                    let rg = if store_register == Register::T0 {
                        Register::T1
                    } else {
                        Register::T0
                    };
                    let label_addr_load_inst = Inst::La(rg, name.clone());
                    vec![label_addr_load_inst, Inst::Sw(store_register, rg, 0)]
                } else {
                    stack_used = 4;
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
                let (insts, rg) = self.imm_to_register(
                    &cond,
                    cond_data,
                    false,
                    None,
                    &ctx.stack_map,
                    &mut ctx.value_map,
                );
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
                let args_mv_stack_insts = args.iter().skip(8).enumerate().flat_map(|(idx, val)| {
                    let val_data = ctx.function_data.dfg().value(*val);
                    self.arg_to_stack(idx as i32 * 4, val, val_data, &mut ctx.stack_map)
                });
                insts.extend(args_mv_stack_insts);
                insts.push(Inst::Call(
                    self.func_name_map.get(&call.callee()).unwrap().clone(),
                ));
                stack_used = 4;
                insts.push(Self::store_val_to_stack(
                    Register::A0,
                    *val,
                    stack_offset,
                    &mut ctx.stack_map,
                ));
                insts.push(Inst::Lw(Register::RA, Register::SP, stack_space - 4));
                insts
            }
            ValueKind::GetElemPtr(gep) => {
                let src = gep.src();
                let index = gep.index();
                let index_data = ctx.function_data.dfg().value(index);

                let (mut find_arr_addr, stack_offset) =
                    if let Some(offset) = ctx.stack_map.get(&src) {
                        if Self::slot_holds_addr(ctx.function_data, src) {
                            (
                                vec![
                                    Inst::Addi(Register::T0, Register::SP, *offset),
                                    Inst::Lw(Register::T0, Register::T0, 0),
                                ],
                                stack_offset,
                            )
                        } else {
                            (
                                vec![Inst::Addi(Register::T0, Register::SP, *offset)],
                                stack_offset,
                            )
                        }
                    } else if let Some(arr_name) = self.global_var_map.get(&src) {
                        (vec![Inst::La(Register::T0, arr_name.clone())], stack_offset)
                    } else {
                        panic!("to do");
                    };

                let (mv_index_to_rg, rg) = self.imm_to_register(
                    &index,
                    index_data,
                    false,
                    Some(Register::T0),
                    &ctx.stack_map,
                    &mut ctx.value_map,
                );
                if rg != Register::T1 {
                    panic!("mv index use not T1 but {rg}");
                }
                // 这里假定上面用R1，需要处理，但应该不用急
                let val_data = ctx.function_data.dfg().value(*val);
                let size = if let TypeKind::Pointer(ptr) = val_data.ty().kind() {
                    ptr.size()
                } else {
                    val_data.ty().size()
                };
                let mv_size_to_rg = Inst::Li(Register::T2, size as i32);
                let get_elem_offset = Inst::Mul(Register::T1, Register::T1, Register::T2);
                let find_elem_addr = Inst::Add(Register::T0, Register::T0, Register::T1);

                find_arr_addr.extend(mv_index_to_rg);
                find_arr_addr.extend([mv_size_to_rg, get_elem_offset, find_elem_addr]);
                // 然后把地址存回去
                find_arr_addr.push(Self::store_val_to_stack(
                    Register::T0,
                    *val,
                    stack_offset,
                    &mut ctx.stack_map,
                ));
                stack_used += 4;
                find_arr_addr
            }

            ValueKind::GetPtr(get_ptr) => {
                let src = get_ptr.src();
                let index = get_ptr.index();
                let index_data = ctx.function_data.dfg().value(index);

                let (mut find_arr_addr, stack_offset) =
                    if let Some(offset) = ctx.stack_map.get(&src) {
                        if Self::slot_holds_addr(ctx.function_data, src) {
                            (
                                vec![
                                    Inst::Addi(Register::T0, Register::SP, *offset),
                                    Inst::Lw(Register::T0, Register::T0, 0),
                                ],
                                stack_offset,
                            )
                        } else {
                            (
                                vec![Inst::Addi(Register::T0, Register::SP, *offset)],
                                stack_offset,
                            )
                        }
                    } else if let Some(arr_name) = self.global_var_map.get(&src) {
                        (vec![Inst::La(Register::T0, arr_name.clone())], stack_offset)
                    } else {
                        panic!("to do");
                    };
    
                let (mv_index_to_rg, rg) = self.imm_to_register(
                    &index,
                    index_data,
                    false,
                    Some(Register::T0),
                    &ctx.stack_map,
                    &mut ctx.value_map,
                );
                if rg != Register::T1 {
                    panic!("mv index use not T1 but {rg}");
                }
                // 这里假定上面用R1，需要处理，但应该不用急
                let val_data = ctx.function_data.dfg().value(*val);
                let size = if let TypeKind::Pointer(ptr) = val_data.ty().kind() {
                    ptr.size()
                } else {
                    val_data.ty().size()
                };
                let mv_size_to_rg = Inst::Li(Register::T2, size as i32);
                let get_elem_offset = Inst::Mul(Register::T1, Register::T1, Register::T2);
                let find_elem_addr = Inst::Add(Register::T0, Register::T0, Register::T1);

                find_arr_addr.extend(mv_index_to_rg);
                find_arr_addr.extend([mv_size_to_rg, get_elem_offset, find_elem_addr]);
                // 然后把地址存回去
                find_arr_addr.push(Self::store_val_to_stack(
                    Register::T0,
                    *val,
                    stack_offset,
                    &mut ctx.stack_map,
                ));
                stack_used += 4;
                find_arr_addr
            }
            _ => unreachable!(),
        };
        (insts, stack_used as i32)
    }
}

#[cfg(test)]
mod tests {
    use crate::{Mode, koopa::koopa_gen::KoopaGenerator, sysy};
    use std::fs::read_to_string;
    #[test]
    fn aexp_sysy_2_riscv() {
        koopa::ir::Type::set_ptr_size(4);
        let input = read_to_string("test/lv9/arr.c").unwrap();
        let ast = sysy::CompUnitParser::new().parse(&input).unwrap();
        let mode = Mode::RiscV;
        mode.handle(KoopaGenerator::new().build_program_from_compunit(ast), None);
    }

    #[test]
    fn run_riscv() {
        use std::process::Command;

        let input = std::fs::read_to_string("test/lv9/arr.c").unwrap();
        let ast = crate::sysy::CompUnitParser::new().parse(&input).unwrap();
        let program =
            crate::koopa::koopa_gen::KoopaGenerator::new().build_program_from_compunit(ast);

        // 写到宿主机的 /tmp
        let mut asm = Vec::new();
        crate::mode::Mode::RiscV.write(program, &mut asm);
        std::fs::write("/tmp/t.s", &asm).unwrap();

        let status = Command::new("docker")
            .args([
                "run", "--rm", "-v", "/tmp:/tmp", "maxxing/compiler-dev",
                "sh", "-c",
                "clang /tmp/t.s -c -o /tmp/t.o -target riscv32-unknown-linux-elf -march=rv32im -mabi=ilp32 && \
                ld.lld /tmp/t.o -L/opt/lib/riscv32 -lsysy -o /tmp/t && \
                qemu-riscv32-static /tmp/t",
            ])
            .status()
            .unwrap();

        println!("exit = {:?}", status.code()); // 应该等于 .out 里的值
    }
}
