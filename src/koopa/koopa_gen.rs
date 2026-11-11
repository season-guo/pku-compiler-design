use std::collections::{HashMap, VecDeque};

use crate::ast::{
    aexp::{ABinaryOp, AExp, UnAryOp},
    decl::{Asgn, Decl},
    func::{Block, BlockItem, CompUnit, CompUnitItem, FuncDef, Stmt},
};
use crate::{add_bb, add_value, new_bb, new_value};
use koopa::ir::{
    BasicBlock, BinaryOp, Function, FunctionData, Program, Type, Value, ValueKind,
    builder::{BasicBlockBuilder, GlobalInstBuilder, LocalInstBuilder, ValueBuilder},
};

#[derive(Debug, Clone)]
enum Symbol {
    Const(i32),
    Var(Value),
    Arg(Value),
}

/// 一个 block 当前的 context, 有除了 symbol_map 外的足够信息
#[derive(Debug)]
struct KoopaBlockContext {
    /// 如果该 block 是 if或while 产生的, 应该知道在该 block 结束时要跳到哪
    /// 对于 if, 应当是生成 end_block, 对于 while, 应当是生成的 cond_block
    if_end_jump_tar: Option<BasicBlock>,
    while_end_jump_tar: Option<BasicBlock>,
    /// 当遇到 break 时, 要 jump 到当前 while的 end_block
    while_break_jump_tar: Option<BasicBlock>,
}

pub struct KoopaGenerator {
    block_name: i32, // 自增id, 用于给 block 起名
    symbol_maps: VecDeque<HashMap<String, Symbol>>,
    func_map: HashMap<String, Function>,
    global_var_map: HashMap<String, Symbol>,
}

impl Default for KoopaGenerator {
    fn default() -> Self {
        Self::new()
    }
}

impl KoopaGenerator {
    pub fn new() -> Self {
        Self {
            block_name: 0,
            symbol_maps: VecDeque::new(),
            func_map: HashMap::new(),
            global_var_map: HashMap::new(),
        }
    }

    fn calcul_bef_compile(&self, aexp: AExp) -> i32 {
        match aexp {
            AExp::ANum(num) => num,
            AExp::AVal(ident) => {
                let symbol = self
                    .find_symbol(&ident)
                    .or_else(|| self.global_var_map.get(&ident));
                if let Some(Symbol::Const(num)) = symbol {
                    *num
                } else {
                    panic!("cacul const encounter a var or no such var: {ident}");
                }
            }
            AExp::AUnAry(op, aexp) => {
                let num = self.calcul_bef_compile(*aexp);
                match op {
                    UnAryOp::Plus => num,
                    UnAryOp::Minus => -num,
                    UnAryOp::Not => {
                        if num == 0 {
                            1
                        } else {
                            0
                        }
                    }
                }
            }
            AExp::ABinary(op, lhs, rhs) => {
                let lhs = self.calcul_bef_compile(*lhs);
                let rhs = self.calcul_bef_compile(*rhs);
                match op {
                    ABinaryOp::Plus => lhs + rhs,
                    ABinaryOp::Minus => lhs - rhs,
                    ABinaryOp::Mul => lhs * rhs,
                    ABinaryOp::Mod => lhs % rhs,
                    ABinaryOp::Div => lhs / rhs,
                    ABinaryOp::Or => (lhs != 0 || rhs != 0).into(),
                    ABinaryOp::And => (lhs != 0 && rhs != 0).into(),
                    ABinaryOp::Eq => (lhs == rhs).into(),
                    ABinaryOp::Neq => (lhs != rhs).into(),
                    ABinaryOp::Lt => (lhs < rhs).into(),
                    ABinaryOp::Le => (lhs <= rhs).into(),
                    ABinaryOp::Gt => (lhs > rhs).into(),
                    ABinaryOp::Ge => (lhs >= rhs).into(),
                }
            }
            AExp::AFunc(_, _) => {
                panic!("cacul const encounter an func");
            }
        }
    }

    fn aexp_to_koopa_insts(
        &mut self,
        function_data: &mut FunctionData,
        bb: BasicBlock,
        aexp: AExp,
    ) -> (Value, BasicBlock) {
        match aexp {
            AExp::ANum(num) => (new_value!(function_data).integer(num), bb),
            AExp::AUnAry(op, aexp) => {
                let (pre_value, bb) = self.aexp_to_koopa_insts(function_data, bb, *aexp);
                match op {
                    UnAryOp::Plus => (pre_value, bb),
                    UnAryOp::Minus => {
                        let lhs = new_value!(function_data).integer(0);
                        let val = new_value!(function_data).binary(BinaryOp::Sub, lhs, pre_value);
                        let _ = add_value!(function_data, bb, val);
                        (pre_value, bb)
                    }
                    UnAryOp::Not => {
                        let rhs = new_value!(function_data).integer(0);
                        let val = new_value!(function_data).binary(BinaryOp::Eq, pre_value, rhs);
                        let _ = add_value!(function_data, bb, val);
                        (pre_value, bb)
                    }
                }
            }
            AExp::ABinary(op, lhs, rhs) => {
                let (lhs, lhs_bb) = self.aexp_to_koopa_insts(function_data, bb, *lhs);
                let bin_op = match op {
                    ABinaryOp::Plus => BinaryOp::Add,
                    ABinaryOp::Minus => BinaryOp::Sub,
                    ABinaryOp::Mul => BinaryOp::Mul,
                    ABinaryOp::Mod => BinaryOp::Mod,
                    ABinaryOp::Div => BinaryOp::Div,
                    ABinaryOp::And => {
                        let zero = new_value!(function_data).integer(0);

                        let result_alloc = new_value!(function_data).alloc(Type::get_i32());
                        let store_result = new_value!(function_data).store(zero, result_alloc);
                        let _ = add_value!(function_data, lhs_bb, result_alloc);
                        let _ = add_value!(function_data, lhs_bb, store_result);

                        let both_true_and_end_bb =
                            new_bb!(function_data).basic_block(Some(self.make_block_name()));
                        let false_bb =
                            new_bb!(function_data).basic_block(Some(self.make_block_name()));
                        let cond = new_value!(function_data).binary(BinaryOp::Eq, lhs, zero);
                        let branch =
                            new_value!(function_data).branch(cond, both_true_and_end_bb, false_bb);
                        let _ = add_bb!(function_data, both_true_and_end_bb);
                        let _ = add_bb!(function_data, false_bb);
                        let _ = add_value!(function_data, lhs_bb, cond);
                        let _ = add_value!(function_data, lhs_bb, branch);

                        let (rhs, rhs_bb) = self.aexp_to_koopa_insts(function_data, false_bb, *rhs);
                        let false_val =
                            new_value!(function_data).binary(BinaryOp::NotEq, rhs, zero);
                        let store_result_if_false =
                            new_value!(function_data).store(false_val, result_alloc);
                        let load_result = new_value!(function_data).load(result_alloc);
                        let _ = add_value!(function_data, both_true_and_end_bb, load_result);
                        let _ = add_value!(function_data, rhs_bb, false_val);
                        let _ = add_value!(function_data, rhs_bb, store_result_if_false);

                        let jump_val = new_value!(function_data).jump(both_true_and_end_bb);
                        let _ = add_value!(function_data, rhs_bb, jump_val);
                        let _ = add_value!(function_data, false_bb, jump_val);

                        return (load_result, both_true_and_end_bb);
                    }
                    ABinaryOp::Or => {
                        let zero = new_value!(function_data).integer(0);

                        let result_alloc = new_value!(function_data).alloc(Type::get_i32());
                        let result_val = new_value!(function_data).integer(1);
                        let store_result =
                            new_value!(function_data).store(result_val, result_alloc);
                        let _ = add_value!(function_data, lhs_bb, result_alloc);
                        let _ = add_value!(function_data, lhs_bb, store_result);

                        let cond = new_value!(function_data).binary(BinaryOp::Eq, lhs, zero);
                        let true_bb =
                            new_bb!(function_data).basic_block(Some(self.make_block_name()));
                        let both_false_end_bb =
                            new_bb!(function_data).basic_block(Some(self.make_block_name()));
                        let branch =
                            new_value!(function_data).branch(cond, true_bb, both_false_end_bb);
                        let _ = add_bb!(function_data, true_bb);
                        let _ = add_bb!(function_data, both_false_end_bb);
                        let _ = add_value!(function_data, lhs_bb, cond);
                        let _ = add_value!(function_data, lhs_bb, branch);

                        let (rhs, rhs_bb) = self.aexp_to_koopa_insts(function_data, true_bb, *rhs);
                        let true_val = new_value!(function_data).binary(BinaryOp::NotEq, rhs, zero);
                        let store_result_if_true =
                            new_value!(function_data).store(true_val, result_alloc);
                        let load_result = new_value!(function_data).load(result_alloc);
                        let _ = add_value!(function_data, both_false_end_bb, load_result);
                        let _ = add_value!(function_data, rhs_bb, true_val);
                        let _ = add_value!(function_data, rhs_bb, store_result_if_true);

                        let jump_val = new_value!(function_data).jump(both_false_end_bb);
                        let _ = add_value!(function_data, rhs_bb, jump_val);

                        return (load_result, both_false_end_bb);
                    }
                    ABinaryOp::Eq => BinaryOp::Eq,
                    ABinaryOp::Neq => BinaryOp::NotEq,
                    ABinaryOp::Lt => BinaryOp::Lt,
                    ABinaryOp::Le => BinaryOp::Le,
                    ABinaryOp::Gt => BinaryOp::Gt,
                    ABinaryOp::Ge => BinaryOp::Ge,
                };

                let (rhs, bb) = self.aexp_to_koopa_insts(function_data, lhs_bb, *rhs);
                let expr = new_value!(function_data).binary(bin_op, lhs, rhs);
                let _ = add_value!(function_data, bb, expr);
                (expr, bb)
            }
            AExp::AVal(ident) => match self.find_symbol(&ident) {
                Some(Symbol::Const(num)) => {
                    self.aexp_to_koopa_insts(function_data, bb, AExp::ANum(*num))
                }
                Some(Symbol::Var(val)) => {
                    let expr = new_value!(function_data).load(*val);
                    let _ = add_value!(function_data, bb, expr);
                    (expr, bb)
                }
                Some(Symbol::Arg(val)) => (*val, bb),
                None => panic!("no such value {ident}"),
            },
            AExp::AFunc(ident, params) => {
                let func = *self.find_fn(ident).unwrap();
                let mut last_bb = bb;
                let mut args = vec![];
                for param in params {
                    let param_val;
                    (param_val, last_bb) = self.aexp_to_koopa_insts(function_data, last_bb, param);
                    args.push(param_val);
                }
                let call_func = new_value!(function_data).call(func, args);
                let _ = add_value!(function_data, last_bb, call_func);
                (call_func, last_bb)
            }
        }
    }

    // 基本块是否已经有终结指令(ret / jump / br)
    fn is_terminated(function_data: &FunctionData, bb: &BasicBlock) -> bool {
        function_data
            .layout()
            .bbs()
            .node(bb)
            .and_then(|node| node.insts().back_key().copied())
            .map(|val| matches!(function_data.dfg().value(val).kind(), ValueKind::Return(_) | ValueKind::Jump(_) | ValueKind::Branch(_)))
            .unwrap_or(false)
    }

    fn find_symbol(&self, key: &String) -> Option<&Symbol> {
        self.symbol_maps
            .iter()
            .find_map(|symbol_map| symbol_map.get(key))
            .or_else(|| self.global_var_map.get(key))
    }

    // fn只存在全局的,也就是back
    fn find_fn(&self, key: String) -> Option<&Function> {
        self.func_map.get(&key)
    }

    fn make_block_name(&mut self) -> String {
        self.block_name += 1;
        format!("%block{}", self.block_name)
    }

    fn handle_block(
        &mut self,
        block: Block,
        function_data: &mut FunctionData,
        mut bb: BasicBlock,
        ctx: &KoopaBlockContext,
    ) -> BasicBlock {
        if block.items.is_empty() {
            let ret = new_value!(function_data).ret(None);
            let _ = add_value!(function_data, bb, ret);
            return bb;
        }

        let func_map = HashMap::from_iter(function_data.params().iter().map(|var| {
            let var_name = function_data
                .dfg()
                .value(*var)
                .name()
                .clone()
                .unwrap()
                .trim_matches(['@', '%'])
                .to_owned();
            (var_name, Symbol::Arg(*var))
        }));
        self.symbol_maps.push_front(func_map);
        let mut loc = 0usize;
        let item_len = block.items.len();
        for item in block.items {
            if Self::is_terminated(function_data, &bb) {
                break;
            }
            loc += 1;
            // 当前基本块已经以 ret/jump/br 结尾, 后面的语句不可达, 直接丢弃
            match item {
                BlockItem::Decl(Decl::Const(_, asgns)) => {
                    for Asgn { ident, val } in asgns {
                        let symbol = Symbol::Const(self.calcul_bef_compile(val.clone()));
                        self.symbol_maps
                            .front_mut()
                            .unwrap()
                            .insert(ident.clone(), symbol);
                    }
                }
                BlockItem::Decl(Decl::Var(_, asgns)) => {
                    for Asgn { ident, val } in asgns {
                        let alloc = new_value!(function_data).alloc(Type::get_i32());
                        self.symbol_maps
                            .front_mut()
                            .unwrap()
                            .insert(ident.clone(), Symbol::Var(alloc));
                        let _ = add_value!(function_data, bb, alloc);

                        let store_val;
                        (store_val, bb) = self.aexp_to_koopa_insts(function_data, bb, val.clone());
                        let store = new_value!(function_data).store(store_val, alloc);
                        let _ = add_value!(function_data, bb, store);
                    }
                }
                BlockItem::Decl(Decl::UnInitVar(_, idents)) => {
                    for ident in idents {
                        let alloc = new_value!(function_data).alloc(Type::get_i32());
                        self.symbol_maps
                            .front_mut()
                            .unwrap()
                            .insert(ident.clone(), Symbol::Var(alloc));
                        let _ = add_value!(function_data, bb, alloc);
                    }
                }
                BlockItem::Stmt(Stmt::Ret(aexp)) => {
                    let ret = match aexp {
                        Some(aexp) => {
                            let ret_val;
                            (ret_val, bb) = self.aexp_to_koopa_insts(function_data, bb, aexp);
                            new_value!(function_data).ret(Some(ret_val))
                        }
                        None => new_value!(function_data).ret(None),
                    };

                    let _ = add_value!(function_data, bb, ret);
                }
                BlockItem::Stmt(Stmt::Asgn(Asgn { ident, val })) => {
                    let var = self.find_symbol(&ident).unwrap().clone();
                    if let Symbol::Var(var) = var {
                        let aexp_val;
                        (aexp_val, bb) = self.aexp_to_koopa_insts(function_data, bb, val.clone());
                        let store = new_value!(function_data).store(aexp_val, var);

                        let _ = add_value!(function_data, bb, store);
                    }
                }
                BlockItem::Stmt(Stmt::Exp(exp)) => {
                    if let Some(exp) = exp {
                        bb = self.aexp_to_koopa_insts(function_data, bb, exp).1;
                    }
                }
                BlockItem::Stmt(Stmt::If(cond, true_branch, false_branch)) => {
                    if let Stmt::Exp(None) = *true_branch {
                        if false_branch.is_none() {
                            continue;
                        }
                        if let Some(inner) = false_branch.as_ref()
                            && let Stmt::Exp(None) = **inner
                        {
                            continue;
                        }
                    }

                    let then_bb = new_bb!(function_data).basic_block(Some(self.make_block_name()));
                    let _ = add_bb!(function_data, then_bb);

                    let else_bb = false_branch
                        .is_some()
                        .then(|| new_bb!(function_data).basic_block(Some(self.make_block_name())));

                    let end_bb = if loc == item_len {
                        if let Some(prev) = ctx.if_end_jump_tar {
                            let end_bb =
                                new_bb!(function_data).basic_block(Some(self.make_block_name()));
                            let _ = add_bb!(function_data, end_bb);
                            let jump_prev_end = new_value!(function_data).jump(prev);
                            let _ = add_value!(function_data, end_bb, jump_prev_end);
                            end_bb
                        } else {
                            bb
                        }
                    } else {
                        let end_bb =
                            new_bb!(function_data).basic_block(Some(self.make_block_name()));
                        let _ = add_bb!(function_data, end_bb);
                        end_bb
                    };

                    let cond_val;
                    (cond_val, bb) = self.aexp_to_koopa_insts(function_data, bb, cond);
                    let br_inst = new_value!(function_data).branch(
                        cond_val,
                        then_bb,
                        else_bb.unwrap_or(end_bb),
                    );
                    let _ = add_value!(function_data, bb, br_inst);

                    let jump_end = new_value!(function_data).jump(end_bb);
                    if let Some(else_bb) = else_bb {
                        let _ = add_bb!(function_data, else_bb);
                        let else_ctx = KoopaBlockContext {
                            if_end_jump_tar: Some(end_bb),
                            while_end_jump_tar: ctx.while_end_jump_tar,
                            while_break_jump_tar: ctx.while_break_jump_tar,
                        };
                        let else_end_bb = self.handle_block(
                            Block {
                                items: vec![BlockItem::Stmt(*false_branch.unwrap())],
                            },
                            function_data,
                            else_bb,
                            &else_ctx,
                        );
                        if !Self::is_terminated(function_data, &else_end_bb) {
                            let _ = add_value!(function_data, else_end_bb, jump_end);
                        }
                    }

                    let then_ctx = KoopaBlockContext {
                        if_end_jump_tar: Some(end_bb),
                        while_end_jump_tar: ctx.while_end_jump_tar,
                        while_break_jump_tar: ctx.while_break_jump_tar,
                    };
                    let then_end_bb = self.handle_block(
                        Block {
                            items: vec![BlockItem::Stmt(*true_branch)],
                        },
                        function_data,
                        then_bb,
                        &then_ctx,
                    );
                    if !Self::is_terminated(function_data, &then_end_bb) {
                        let _ = add_value!(function_data, then_end_bb, jump_end);
                    }

                    bb = end_bb;
                }
                BlockItem::Stmt(Stmt::While(cond, do_stmt)) => {
                    let cond_bb = new_bb!(function_data).basic_block(Some(self.make_block_name()));
                    let cond_bb_clone = cond_bb;
                    let _ = add_bb!(function_data, cond_bb);
                    let jump_cond_block = new_value!(function_data).jump(cond_bb);
                    let _ = add_value!(function_data, bb, jump_cond_block);
                    let (cond_val, cond_bb) =
                        self.aexp_to_koopa_insts(function_data, cond_bb, cond);

                    let while_bb = new_bb!(function_data).basic_block(Some(self.make_block_name()));
                    let end_bb = new_bb!(function_data).basic_block(Some(self.make_block_name()));
                    let _ = add_bb!(function_data, end_bb);
                    let _ = add_bb!(function_data, while_bb);
                    let cond_branch = new_value!(function_data).branch(cond_val, while_bb, end_bb);
                    let _ = add_value!(function_data, cond_bb, cond_branch);

                    bb = end_bb;
                    let while_ctx = KoopaBlockContext {
                        if_end_jump_tar: ctx.if_end_jump_tar,
                        while_end_jump_tar: Some(cond_bb_clone),
                        while_break_jump_tar: Some(end_bb),
                    };
                    let while_end_bb = self.handle_block(
                        Block {
                            items: vec![BlockItem::Stmt(*do_stmt)],
                        },
                        function_data,
                        while_bb,
                        &while_ctx,
                    );
                    if !Self::is_terminated(function_data, &while_end_bb) {
                        let jump_while_begin = new_value!(function_data).jump(cond_bb_clone);
                        let _ = add_value!(function_data, while_end_bb, jump_while_begin);
                    }
                }
                BlockItem::Stmt(Stmt::Break) => {
                    let jump_out =
                        new_value!(function_data).jump(ctx.while_break_jump_tar.unwrap());
                    let _ = add_value!(function_data, bb, jump_out);
                }
                BlockItem::Stmt(Stmt::Continue) => {
                    let jump_begin =
                        new_value!(function_data).jump(ctx.while_end_jump_tar.unwrap());
                    let _ = add_value!(function_data, bb, jump_begin);
                }
                BlockItem::Stmt(Stmt::Block(inner_block)) => {
                    bb = self.handle_block(inner_block, function_data, bb, ctx);
                }
            }
        }
        self.symbol_maps.pop_front();
        bb
    }

    pub fn build_program_from_compunit(mut self, comp_unit: CompUnit) -> Program {
        let mut program = Program::new();
        let comp_unit_items = comp_unit.items;

        // 预先声明库函数，垃圾活
        for func_name in ["getint", "getch"] {
            let func_decl = program.new_func_decl(format!("@{func_name}"), vec![], Type::get_i32());
            self.func_map.insert(func_name.to_owned(), func_decl);
        }
        {
            let func_name = "getarray";
            let func_decl = program.new_func_decl(
                format!("@{func_name}"),
                vec![Type::get_pointer(Type::get_i32())],
                Type::get_i32(),
            );
            self.func_map.insert(func_name.to_owned(), func_decl);
        }
        for func_name in ["putint", "putch"] {
            let func_decl = program.new_func_decl(
                format!("@{func_name}"),
                vec![Type::get_i32()],
                Type::get_unit(),
            );
            self.func_map.insert(func_name.to_owned(), func_decl);
        }
        {
            let func_name = "putarray";
            let func_decl = program.new_func_decl(
                format!("@{func_name}"),
                vec![Type::get_i32(), Type::get_pointer(Type::get_i32())],
                Type::get_unit(),
            );
            self.func_map.insert(func_name.to_owned(), func_decl);
        }
        for func_name in ["starttime", "stoptime"] {
            let func_decl =
                program.new_func_decl(format!("@{func_name}"), vec![], Type::get_unit());
            self.func_map.insert(func_name.to_owned(), func_decl);
        }

        let _ = comp_unit_items
            .iter()
            .filter_map(|item| {
                if let CompUnitItem::Decl(decl) = item {
                    Some(decl)
                } else {
                    None
                }
            })
            .map(|decl| {
                match decl {
                    Decl::Const(_, asgns) => {
                        for Asgn { ident, val } in asgns {
                            let const_val = self.calcul_bef_compile(val.clone());

                            let symbol = Symbol::Const(const_val);
                            self.global_var_map.insert(ident.clone(), symbol);
                        }
                    }
                    Decl::Var(_, asgns) => {
                        for Asgn { ident, val } in asgns {
                            // 暂时不知道这玩意具体有啥，先假设能calcul然后塞成integer
                            let num = self.calcul_bef_compile(val.clone());
                            let val = program.new_value().integer(num);
                            let alloc = program.new_value().global_alloc(val);
                            self.global_var_map
                                .insert(ident.clone(), Symbol::Var(alloc));
                            program.set_value_name(alloc, Some(format!("@{ident}")));
                        }
                    }
                    Decl::UnInitVar(tp, idents) => {
                        for ident in idents {
                            let zero_init = program.new_value().zero_init(tp.clone().into());
                            let alloc = program.new_value().global_alloc(zero_init);
                            self.global_var_map
                                .insert(ident.clone(), Symbol::Var(alloc));
                            program.set_value_name(alloc, Some(format!("@{ident}")));
                        }
                    }
                }
            })
            .collect::<Vec<_>>();

        // 首先要先声明下函数,不然直接处理找不到
        let func_refs = comp_unit_items
            .into_iter()
            .filter_map(|item| {
                if let CompUnitItem::FuncDef(func_def) = item {
                    Some(func_def)
                } else {
                    None
                }
            })
            .map(
                |FuncDef {
                     ident,
                     func_type,
                     params,
                     block,
                 }| {
                    let func_type = func_type.into();
                    let func_name = format!("@{}", ident);
                    let params = params
                        .into_iter()
                        .map(|(tp, ident)| (Some(format!("@{}", ident)), tp.into()))
                        .collect();
                    let func =
                        program.new_func_def_with_param_names(func_name.clone(), params, func_type);
                    let func_ref = program.func_mut(func);

                    let entry = new_bb!(func_ref).basic_block(Some("%entry".into()));
                    let _ = add_bb!(func_ref, entry);
                    self.func_map.insert(ident, func);
                    (func, entry, block)
                },
            )
            .collect::<Vec<_>>();

        for (func, entry, block) in func_refs {
            let ctx = KoopaBlockContext {
                if_end_jump_tar: None,
                while_end_jump_tar: None,
                while_break_jump_tar: None,
            };
            let func_data = program.func_mut(func);
            let bb = self.handle_block(block.clone(), func_data, entry, &ctx);
            if !Self::is_terminated(func_data, &bb) {
                let ret = new_value!(func_data).ret(None);
                let _ = add_value!(func_data, bb, ret);
            }
        }
        program
    }
}

#[cfg(test)]
mod tests {
    use crate::mode::Mode;
    use crate::sysy;
    use std::fs::read_to_string;

    #[test]
    fn aexp_sysy_2_ast() {
        let input = read_to_string("test/lv7/while.c").unwrap();
        let ast = sysy::CompUnitParser::new().parse(&input).unwrap();
        println!("{:#?}", ast);
    }

    #[test]
    fn aexp_sysy_2_koopa() {
        let input = read_to_string("test/lv8/10_complex.c").unwrap();
        let ast = sysy::CompUnitParser::new().parse(&input).unwrap();
        let builder = crate::koopa::koopa_gen::KoopaGenerator::new();
        let mode = Mode::Koopa;
        mode.handle(builder.build_program_from_compunit(ast), None);
    }
}
