use core::panic;
use std::collections::{HashMap, VecDeque};

use crate::ast::{
    aexp::{ABinaryOp, AExp, UnAryOp},
    decl::{Asgn, Decl, InitVal, VarDef},
    func::{Block, BlockItem, CompUnit, CompUnitItem, FuncDef, Stmt},
    r#type::get_arr_type,
};
use crate::{add_bb, add_value, new_bb, new_value};
use koopa::ir::{
    BasicBlock, BinaryOp, Function, FunctionData, Program, Type, TypeKind, Value, ValueKind,
    builder::{BasicBlockBuilder, EntityInfoQuerier, GlobalInstBuilder, LocalInstBuilder, ValueBuilder},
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
    /// 如果该 block 是 while 产生的, 应该知道在该 block 结束时要跳到哪
    /// 对于 while, 应当是生成的 cond_block
    while_end_jump_tar: Option<BasicBlock>,
    /// 当遇到 break 时, 要 jump 到当前 while的 end_block
    while_break_jump_tar: Option<BasicBlock>,
}

pub struct KoopaGenerator {
    block_name: i32, // 自增id, 用于给 block 起名
    symbol_maps: VecDeque<HashMap<String, Symbol>>,
    func_map: HashMap<String, Function>,
    global_var_map: HashMap<String, Symbol>,
    // 当前函数形参的符号: 标量形参已 alloc 到栈上, 数组形参仍是指针(Symbol::Arg)
    cur_func_params: HashMap<String, Symbol>,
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
            cur_func_params: HashMap::new(),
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
            AExp::AArrElem(_, _) => {
                panic!("cacul const encouter an array");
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
                        (val, bb)
                    }
                    UnAryOp::Not => {
                        let rhs = new_value!(function_data).integer(0);
                        let val = new_value!(function_data).binary(BinaryOp::Eq, pre_value, rhs);
                        let _ = add_value!(function_data, bb, val);
                        (val, bb)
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
                    // 左值实参: 数组对象退化成首元素指针, 标量对象 load 成值
                    let (param_val, next_bb) = match param {
                        AExp::AVal(name) => {
                            let symbol = self.find_symbol(&name).cloned();
                            match symbol {
                                Some(Symbol::Var(val)) => {
                                    self.arg_from_addr(function_data, last_bb, val)
                                }
                                _ => self.aexp_to_koopa_insts(
                                    function_data,
                                    last_bb,
                                    AExp::AVal(name),
                                ),
                            }
                        }
                        AExp::AArrElem(ident, indexs) => {
                            let (ptr, next_bb) =
                                self.aarr_elem_ptr(function_data, last_bb, ident, indexs);
                            self.arg_from_addr(function_data, next_bb, ptr)
                        }
                        other => self.aexp_to_koopa_insts(function_data, last_bb, other),
                    };
                    last_bb = next_bb;
                    args.push(param_val);
                }
                let call_func = new_value!(function_data).call(func, args);
                let _ = add_value!(function_data, last_bb, call_func);
                (call_func, last_bb)
            }
            AExp::AArrElem(ident, indexs) => {
                let (ptr, last_bb) = self.aarr_elem_ptr(function_data, bb, ident, indexs);
                let load = new_value!(function_data).load(ptr);
                let _ = add_value!(function_data, last_bb, load);
                (load, last_bb)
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
            .map(|val| {
                matches!(
                    function_data.dfg().value(val).kind(),
                    ValueKind::Return(_) | ValueKind::Jump(_) | ValueKind::Branch(_)
                )
            })
            .unwrap_or(false)
    }

    fn find_symbol(&self, key: &String) -> Option<&Symbol> {
        self.symbol_maps
            .iter()
            .find_map(|symbol_map| symbol_map.get(key))
            .or_else(|| self.global_var_map.get(key))
    }

    /// 计算 AArrElem 的地址(不 load).
    /// 第一个下标: 数组变量用 getelemptr 进入数组, 数组形参本身是指针, 用 getptr 做指针算术;
    /// 后续下标: 还指向数组就 getelemptr, 已经指向元素就 getptr.
    fn aarr_elem_ptr(
        &mut self,
        function_data: &mut FunctionData,
        bb: BasicBlock,
        ident: String,
        indexs: Vec<AExp>,
    ) -> (Value, BasicBlock) {
        let symbol = self
            .find_symbol(&ident)
            .cloned()
            .unwrap_or_else(|| panic!("no such array {ident}"));
        let (mut arr, base_is_arg, mut last_bb) = match symbol {
            Symbol::Var(val) => (val, false, bb),
            Symbol::Arg(val) => (val, true, bb),
            _ => panic!("try get arr from symbol map failed"),
        };
        let mut index_vals = vec![];
        for index in indexs {
            let index_val;
            (index_val, last_bb) = self.aexp_to_koopa_insts(function_data, last_bb, index);
            index_vals.push(index_val);
        }
        for (i, index_val) in index_vals.into_iter().enumerate() {
            let use_ptr = if i == 0 {
                base_is_arg
            } else {
                let ty = new_value!(function_data).value_type(arr);
                match ty.kind() {
                    TypeKind::Pointer(inner) => !matches!(inner.kind(), TypeKind::Array(_, _)),
                    _ => true,
                }
            };
            let next = if use_ptr {
                new_value!(function_data).get_ptr(arr, index_val)
            } else {
                new_value!(function_data).get_elem_ptr(arr, index_val)
            };
            let _ = add_value!(function_data, last_bb, next);
            arr = next;
        }
        (arr, last_bb)
    }

    /// 左值作为实参: 数组对象退化成首元素指针, 标量对象 load 成值.
    fn arg_from_addr(
        &mut self,
        function_data: &mut FunctionData,
        bb: BasicBlock,
        ptr: Value,
    ) -> (Value, BasicBlock) {
        let ty = new_value!(function_data).value_type(ptr);
        let pointee_is_arr = match ty.kind() {
            TypeKind::Pointer(inner) => matches!(inner.kind(), TypeKind::Array(_, _)),
            _ => false,
        };
        if pointee_is_arr {
            let zero = new_value!(function_data).integer(0);
            let gep = new_value!(function_data).get_elem_ptr(ptr, zero);
            let _ = add_value!(function_data, bb, gep);
            (gep, bb)
        } else {
            let load = new_value!(function_data).load(ptr);
            let _ = add_value!(function_data, bb, load);
            (load, bb)
        }
    }

    // fn只存在全局的,也就是back
    fn find_fn(&self, key: String) -> Option<&Function> {
        self.func_map.get(&key)
    }

    fn make_block_name(&mut self) -> String {
        self.block_name += 1;
        format!("%block{}", self.block_name)
    }

    /// 嵌套不完整数组 -> 1维补0完整数组
    /// 有个问题是这样我们是否不能更好利用寄存器
    /// 不过目前 store 全写到栈里也无所谓（寄存器分配我估计我不会写到那）
    /// 一个可能的想法是变成返回 () -> Value 闭包 Vec
    /// 或者这里别做完，只填到AExp
    fn handle_arr(
        &mut self,
        function_data: &mut FunctionData,
        mut bb: BasicBlock,
        arr: Vec<InitVal>,
        dims: Vec<usize>,
        dim_fold: usize,
    ) -> (Vec<Value>, BasicBlock) {
        if dims.is_empty() {
            return (vec![], bb);
        }

        let dim_n = *dims.last().unwrap();
        let new_dims = dims.iter().skip(1).cloned().collect::<Vec<_>>();
        let mut result = vec![];
        // matched 实际上并不是目前匹配了多少， 只保证值和匹配的 mod dim_n 一致
        let mut matched = 0;
        for val in arr {
            match val {
                InitVal::List(list) => {
                    if matched % dim_n != 0 {
                        panic!("数组初始化元素不对齐");
                    }
                    let mut dim_fold = 1;
                    for dim_i in new_dims.iter().rev() {
                        if matched % dim_i != 0 {
                            matched += dim_fold;
                            break;
                        } else {
                            dim_fold *= dim_i;
                        }
                    }

                    let vals;
                    (vals, bb) =
                        self.handle_arr(function_data, bb, list, new_dims.clone(), dim_fold);
                    result.extend(vals);
                }
                InitVal::Exp(exp) => {
                    matched += 1;
                    let val;
                    (val, bb) = self.aexp_to_koopa_insts(function_data, bb, exp);
                    result.push(val);
                }
            }
        }

        if dim_fold < result.len() {
            panic!("elem_need {dim_fold} is lt result.len {}", result.len());
        }

        result.extend([new_value!(function_data).integer(0)].repeat(dim_fold - result.len()));
        (result, bb)
    }

    fn handle_arr_bef_compile(
        &self,
        arr: &Vec<InitVal>,
        dims: Vec<usize>,
        dim_fold: usize,
    ) -> Vec<i32> {
        if dims.is_empty() {
            return vec![];
        }

        let dim_n = *dims.last().unwrap();
        let new_dims = dims.iter().skip(1).cloned().collect::<Vec<_>>();
        let mut result = vec![];
        let mut matched = 0;
        for val in arr {
            match val {
                InitVal::List(list) => {
                    if matched % dim_n != 0 {
                        panic!("数组初始化元素不对齐");
                    }

                    let mut dim_fold = 1;
                    for dim_i in new_dims.iter().rev() {
                        if matched % dim_i != 0 {
                            matched += dim_fold;
                            break;
                        } else {
                            dim_fold *= dim_i;
                        }
                    }
                    let vals = self.handle_arr_bef_compile(list, new_dims.clone(), dim_fold);
                    result.extend(vals);
                }
                InitVal::Exp(exp) => {
                    matched += 1;
                    let val = self.calcul_bef_compile(exp.clone());
                    result.push(val);
                }
            }
        }

        if dim_fold < result.len() {
            panic!("elem_need {dim_fold} is lt result.len {}", result.len());
        }

        result.extend([0].repeat(dim_fold - result.len()));
        result
    }

    fn handled_arr_to_aggregate_bef_compile(
        arr: Vec<Value>,
        rev_dims: &[usize],
        program: &mut Program,
    ) -> Vec<Value> {
        let Some(dim) = rev_dims.first() else {
            return arr;
        };

        let new_dims = &rev_dims.iter().skip(1).cloned().collect::<Vec<_>>();
        let son_aggregates = arr
            .chunks(*dim)
            .map(|chunk| program.new_value().aggregate(chunk.to_vec()))
            .collect();
        Self::handled_arr_to_aggregate_bef_compile(son_aggregates, new_dims, program)
    }

    fn get_elem_ptrs(
        arr: Value,
        dims: Vec<usize>,
        function_data: &mut FunctionData,
        bb: &BasicBlock,
    ) -> Vec<Value> {
        let Some(dim) = dims.first().cloned() else {
            return vec![arr];
        };
        let mut arr_ptrs = vec![];
        let new_dims = dims.into_iter().skip(1).collect::<Vec<_>>();
        for idx in 0..dim {
            let idx = new_value!(function_data).integer(idx as i32);
            let get_elem = new_value!(function_data).get_elem_ptr(arr, idx);
            let _ = add_value!(function_data, *bb, get_elem);
            arr_ptrs.extend(Self::get_elem_ptrs(
                get_elem,
                new_dims.clone(),
                function_data,
                bb,
            ));
        }
        arr_ptrs
    }

    fn handle_block(
        &mut self,
        block: Block,
        function_data: &mut FunctionData,
        mut bb: BasicBlock,
        ctx: &KoopaBlockContext,
    ) -> BasicBlock {
        if block.items.is_empty() {
            // 空块是 no-op, 不能在这里生成 ret(它可能是嵌套块, 而且 i32 函数不能 ret unit)
            return bb;
        }

        // 形参符号在进入函数体前已经准备好(标量形参 alloc 到栈上, 数组形参是指针)
        self.symbol_maps.push_front(self.cur_func_params.clone());
        for item in block.items {
            if Self::is_terminated(function_data, &bb) {
                break;
            }
            // 当前基本块已经以 ret/jump/br 结尾, 后面的语句不可达, 直接丢弃
            match item {
                BlockItem::Decl(Decl::Const(tp, asgns)) => {
                    for Asgn { ident, val, dims } in asgns {
                        if !dims.is_empty() {
                            let dims = dims
                                .into_iter()
                                .map(|dim| self.calcul_bef_compile(dim) as usize)
                                .collect::<Vec<_>>();
                            let alloc = new_value!(function_data).alloc(get_arr_type(tp, &dims));
                            self.symbol_maps
                                .front_mut()
                                .unwrap()
                                .insert(ident.clone(), Symbol::Var(alloc));
                            let _ = add_value!(function_data, bb, alloc);
                            let InitVal::List(val) = val else {
                                panic!("init an arr with a int");
                            };
                            let dim_fold = dims.iter().product();
                            let arr_val;
                            (arr_val, bb) =
                                self.handle_arr(function_data, bb, val, dims.clone(), dim_fold);
                            let elem_ptrs = Self::get_elem_ptrs(alloc, dims, function_data, &bb);
                            for (ptr, val) in elem_ptrs.into_iter().zip(arr_val) {
                                let store = new_value!(function_data).store(val, ptr);
                                let _ = add_value!(function_data, bb, store);
                            }
                        } else {
                            let InitVal::Exp(val) = val else {
                                panic!("init an not arr with arr");
                            };
                            let symbol = Symbol::Const(self.calcul_bef_compile(val.clone()));
                            self.symbol_maps
                                .front_mut()
                                .unwrap()
                                .insert(ident.clone(), symbol);
                        }
                    }
                }
                BlockItem::Decl(Decl::Var(tp, defs)) => {
                    for VarDef { ident, dims, val } in defs {
                        if !dims.is_empty() {
                            let dims = dims
                                .into_iter()
                                .map(|dim| self.calcul_bef_compile(dim) as usize)
                                .collect::<Vec<_>>();
                            let alloc = new_value!(function_data).alloc(get_arr_type(tp, &dims));
                            self.symbol_maps
                                .front_mut()
                                .unwrap()
                                .insert(ident.clone(), Symbol::Var(alloc));
                            let _ = add_value!(function_data, bb, alloc);
                            if let Some(val) = val {
                                let InitVal::List(val) = val else {
                                    panic!("init an arr with a int");
                                };
                                let dim_fold = dims.iter().product();
                                let arr_val;
                                (arr_val, bb) =
                                    self.handle_arr(function_data, bb, val, dims.clone(), dim_fold);
                                let elem_ptrs =
                                    Self::get_elem_ptrs(alloc, dims, function_data, &bb);
                                for (ptr, val) in elem_ptrs.into_iter().zip(arr_val) {
                                    let store = new_value!(function_data).store(val, ptr);
                                    let _ = add_value!(function_data, bb, store);
                                }
                            }
                        } else {
                            let alloc = new_value!(function_data).alloc(Type::get_i32());
                            self.symbol_maps
                                .front_mut()
                                .unwrap()
                                .insert(ident.clone(), Symbol::Var(alloc));
                            let _ = add_value!(function_data, bb, alloc);

                            if let Some(val) = val {
                                let InitVal::Exp(val) = val else {
                                    panic!("init an arr with a int");
                                };
                                let store_val;
                                (store_val, bb) = self.aexp_to_koopa_insts(function_data, bb, val);
                                let store = new_value!(function_data).store(store_val, alloc);
                                let _ = add_value!(function_data, bb, store);
                            }
                        }
                    }
                }
                BlockItem::Decl(Decl::UnInitVar(tp, idents)) => {
                    for (ident, dims) in idents {
                        if !dims.is_empty() {
                            let dims = dims
                                .into_iter()
                                .map(|dim| self.calcul_bef_compile(dim) as usize)
                                .collect::<Vec<_>>();
                            let alloc = new_value!(function_data).alloc(get_arr_type(tp, &dims));
                            self.symbol_maps
                                .front_mut()
                                .unwrap()
                                .insert(ident.clone(), Symbol::Var(alloc));
                            let _ = add_value!(function_data, bb, alloc);
                        } else {
                            let alloc = new_value!(function_data).alloc(Type::get_i32());
                            self.symbol_maps
                                .front_mut()
                                .unwrap()
                                .insert(ident.clone(), Symbol::Var(alloc));
                            let _ = add_value!(function_data, bb, alloc);
                        }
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
                BlockItem::Stmt(Stmt::Asgn(Asgn { ident, val, dims })) => {
                    // 数组赋值右侧只能是 AExp, 不能是 {AExp}
                    let val = match val {
                        InitVal::Exp(val) => val,
                        InitVal::List(_) => panic!("asgn an arr with a int"),
                    };
                    if !dims.is_empty() {
                        // 元素赋值: 和读取共用同一套寻址(支持数组形参和多级下标)
                        let (ptr, next_bb) =
                            self.aarr_elem_ptr(function_data, bb, ident, dims);
                        bb = next_bb;
                        let store_val;
                        (store_val, bb) = self.aexp_to_koopa_insts(function_data, bb, val);
                        let store = new_value!(function_data).store(store_val, ptr);
                        let _ = add_value!(function_data, bb, store);
                    } else {
                        // 标量赋值: 局部/全局变量
                        let symbol = self.find_symbol(&ident).unwrap().clone();
                        match symbol {
                            Symbol::Var(var) => {
                                let store_val;
                                (store_val, bb) =
                                    self.aexp_to_koopa_insts(function_data, bb, val);
                                let store = new_value!(function_data).store(store_val, var);
                                let _ = add_value!(function_data, bb, store);
                            }
                            Symbol::Arg(_) => panic!("暂不支持给标量形参赋值: {ident}"),
                            Symbol::Const(_) => panic!("不能给常量赋值: {ident}"),
                        }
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

                    // 没有 else 时, false 分支直接落到合并块, 合并块必须先建
                    let fall_through_bb = if else_bb.is_none() {
                        let b = new_bb!(function_data).basic_block(Some(self.make_block_name()));
                        let _ = add_bb!(function_data, b);
                        Some(b)
                    } else {
                        None
                    };

                    let cond_val;
                    (cond_val, bb) = self.aexp_to_koopa_insts(function_data, bb, cond);
                    let br_inst = new_value!(function_data).branch(
                        cond_val,
                        then_bb,
                        else_bb.unwrap_or_else(|| fall_through_bb.unwrap()),
                    );
                    let _ = add_value!(function_data, bb, br_inst);

                    let then_ctx = KoopaBlockContext {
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

                    let else_end_bb = if let Some(else_bb) = else_bb {
                        let _ = add_bb!(function_data, else_bb);
                        let else_ctx = KoopaBlockContext {
                            while_end_jump_tar: ctx.while_end_jump_tar,
                            while_break_jump_tar: ctx.while_break_jump_tar,
                        };
                        Some(self.handle_block(
                            Block {
                                items: vec![BlockItem::Stmt(*false_branch.unwrap())],
                            },
                            function_data,
                            else_bb,
                            &else_ctx,
                        ))
                    } else {
                        None
                    };

                    // 只有存在未终结的分支时才需要合并块
                    let need_end = !Self::is_terminated(function_data, &then_end_bb)
                        || else_end_bb
                            .as_ref()
                            .is_some_and(|b| !Self::is_terminated(function_data, b));
                    let end_bb = match fall_through_bb {
                        Some(b) => Some(b),
                        None if need_end => {
                            let b = new_bb!(function_data).basic_block(Some(self.make_block_name()));
                            let _ = add_bb!(function_data, b);
                            Some(b)
                        }
                        None => None,
                    };

                    if let Some(end_bb) = end_bb {
                        if !Self::is_terminated(function_data, &then_end_bb) {
                            let j = new_value!(function_data).jump(end_bb);
                            let _ = add_value!(function_data, then_end_bb, j);
                        }
                        if let Some(else_end_bb) = else_end_bb {
                            if !Self::is_terminated(function_data, &else_end_bb) {
                                let j = new_value!(function_data).jump(end_bb);
                                let _ = add_value!(function_data, else_end_bb, j);
                            }
                        }
                        bb = end_bb;
                    } else {
                        // 两个分支都终结, 后面不可达; 用已终结的块让外层停止
                        bb = then_end_bb;
                    }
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
            .map(|decl| match decl {
                Decl::Const(_, asgns) => {
                    for Asgn { ident, val, dims } in asgns {
                        if !dims.is_empty() {
                            let InitVal::List(val) = val else {
                                panic!("asgn int to list");
                            };
                            let dims = dims
                                .iter()
                                .map(|dim| self.calcul_bef_compile(dim.clone()) as usize)
                                .collect::<Vec<_>>();
                            let dims_fold = dims.iter().product::<usize>();
                            let rev_dims = dims.iter().rev().cloned().collect::<Vec<_>>();
                            let val = self
                                .handle_arr_bef_compile(val, dims, dims_fold)
                                .into_iter()
                                .map(|val| program.new_value().integer(val))
                                .collect();
                            let val = Self::handled_arr_to_aggregate_bef_compile(
                                val,
                                &rev_dims,
                                &mut program,
                            );
                            let val = if val.len() == 1 {
                                val[0]
                            } else {
                                program.new_value().aggregate(val)
                            };
                            let alloc = program.new_value().global_alloc(val);
                            self.global_var_map
                                .insert(ident.clone(), Symbol::Var(alloc));
                            program.set_value_name(alloc, Some(format!("@{ident}")));
                        } else {
                            let InitVal::Exp(val) = val else {
                                panic!("asgn list to int");
                            };
                            let const_val = self.calcul_bef_compile(val.clone());

                            let symbol = Symbol::Const(const_val);
                            self.global_var_map.insert(ident.clone(), symbol);
                        }
                    }
                }
                Decl::Var(tp, defs) => {
                    for VarDef { ident, dims, val } in defs {
                        let alloc = if !dims.is_empty() {
                            let dims = dims
                                .iter()
                                .map(|dim| self.calcul_bef_compile(dim.clone()) as usize)
                                .collect::<Vec<_>>();
                            match val {
                                Some(InitVal::List(val)) => {
                                    let rev_dims = dims.iter().rev().cloned().collect::<Vec<_>>();
                                    let dims_fold = dims.iter().product();
                                    let val = self
                                        .handle_arr_bef_compile(val, dims, dims_fold)
                                        .into_iter()
                                        .map(|val| program.new_value().integer(val))
                                        .collect();
                                    let val = Self::handled_arr_to_aggregate_bef_compile(
                                        val,
                                        &rev_dims,
                                        &mut program,
                                    );
                                    let val = if val.len() == 1 {
                                        val[0]
                                    } else {
                                        program.new_value().aggregate(val)
                                    };
                                    let alloc = program.new_value().global_alloc(val);
                                    program.set_value_name(alloc, Some(format!("@{ident}")));
                                    alloc
                                }
                                None => {
                                    let zero =
                                        program.new_value().zero_init(get_arr_type(*tp, &dims));
                                    let alloc = program.new_value().global_alloc(zero);
                                    program.set_value_name(alloc, Some(format!("@{ident}")));
                                    alloc
                                }
                                Some(InitVal::Exp(_)) => panic!("asgn int to list"),
                            }
                        } else {
                            match val {
                                Some(InitVal::Exp(val)) => {
                                    let num = self.calcul_bef_compile(val.clone());
                                    let val = program.new_value().integer(num);
                                    program.new_value().global_alloc(val)
                                }
                                None => {
                                    let zero = program.new_value().zero_init(Type::get_i32());
                                    program.new_value().global_alloc(zero)
                                }
                                Some(InitVal::List(_)) => panic!("asgn list to int"),
                            }
                        };
                        self.global_var_map
                            .insert(ident.clone(), Symbol::Var(alloc));
                        program.set_value_name(alloc, Some(format!("@{ident}")));
                    }
                }
                Decl::UnInitVar(tp, idents) => {
                    for (ident, dims) in idents {
                        let tp = if !dims.is_empty() {
                            let dims = dims
                                .iter()
                                .map(|dim| self.calcul_bef_compile(dim.clone()) as usize)
                                .collect::<Vec<_>>();
                            get_arr_type(*tp, &dims)
                        } else {
                            (*tp).into()
                        };
                        let zero_init = program.new_value().zero_init(tp.clone());
                        let alloc = program.new_value().global_alloc(zero_init);
                        self.global_var_map
                            .insert(ident.clone(), Symbol::Var(alloc));
                        program.set_value_name(alloc, Some(format!("@{ident}")));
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
                        .map(|(tp, ident, dims)| {
                            let tp = if let Some(dims) = dims {
                                let dims = dims.into_iter().map(|dim| self.calcul_bef_compile(dim) as usize).collect::<Vec<_>>();
                                let tp = get_arr_type(tp, &dims).into();
                                koopa::ir::Type::get_pointer(tp)
                            } else {
                                tp.into()
                            }; 
                            (Some(format!("@{}", ident)), tp)
                        })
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
                while_end_jump_tar: None,
                while_break_jump_tar: None,
            };
            let func_data = program.func_mut(func);

            // 准备形参符号: 标量形参 alloc 到栈上并存入初值(允许函数内重新赋值),
            // 数组形参本身就是指针, 保持 Symbol::Arg
            let params: Vec<(String, Value, Type)> = func_data
                .params()
                .iter()
                .map(|var| {
                    let data = func_data.dfg().value(*var);
                    let name = data
                        .name()
                        .clone()
                        .unwrap()
                        .trim_matches(['@', '%'])
                        .to_owned();
                    (name, *var, data.ty().clone())
                })
                .collect();
            let mut params_map = HashMap::new();
            for (name, var, ty) in params {
                let symbol = if matches!(ty.kind(), TypeKind::Pointer(_)) {
                    Symbol::Arg(var)
                } else {
                    let alloc = new_value!(func_data).alloc(ty);
                    let store = new_value!(func_data).store(var, alloc);
                    let _ = add_value!(func_data, entry, alloc);
                    let _ = add_value!(func_data, entry, store);
                    Symbol::Var(alloc)
                };
                params_map.insert(name, symbol);
            }
            self.cur_func_params = params_map;

            let bb = self.handle_block(block.clone(), func_data, entry, &ctx);
            if !Self::is_terminated(func_data, &bb) {
                // 函数落到末尾: unit 函数返回空, i32 函数兜底返回 0
                let ret = match func_data.ty().kind() {
                    TypeKind::Function(_, ret_ty) if ret_ty.is_unit() => {
                        new_value!(func_data).ret(None)
                    }
                    _ => {
                        let zero = new_value!(func_data).integer(0);
                        new_value!(func_data).ret(Some(zero))
                    }
                };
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
        let input = read_to_string("test/lv9/arr.c").unwrap();
        let ast = sysy::CompUnitParser::new().parse(&input).unwrap();
        println!("{:#?}", ast);
    }

    #[test]
    fn aexp_sysy_2_koopa() {
        let input = read_to_string("test/lv9/arr.c").unwrap();
        let ast = sysy::CompUnitParser::new().parse(&input).unwrap();
        let builder = crate::koopa::koopa_gen::KoopaGenerator::new();
        let mode = Mode::Koopa;
        mode.handle(builder.build_program_from_compunit(ast), None);
    }
}
