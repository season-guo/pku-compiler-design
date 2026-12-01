use crate::ast::aexp::AExp;
use crate::ast::r#type::Type;

#[derive(Debug, Clone)]
pub enum Decl {
    Const(Type, Vec<Asgn>),
    Var(Type, Vec<VarDef>),
    UnInitVar(Type, Vec<(String, Vec<AExp>)>),
}

// 变量声明里的单个定义: 名字 + 可选维度 + 可选初值
#[derive(Debug, Clone)]
pub struct VarDef {
    pub ident: String,
    pub dims: Vec<AExp>,
    pub val: Option<InitVal>,
}

#[derive(Debug, Clone)]
pub struct Asgn {
    pub ident: String,
    pub val: InitVal,
    pub dims: Vec<AExp>,
}

#[derive(Debug, Clone)]
pub enum InitVal {
    List(Vec<InitVal>),
    Exp(AExp),
}
