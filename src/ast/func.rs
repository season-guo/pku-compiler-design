use crate::ast::aexp::AExp;
use crate::ast::decl::{Asgn, Decl};
use crate::ast::r#type::Type;

#[derive(Debug)]
pub enum CompUnitItem {
    FuncDef(FuncDef),
    Decl(Decl),
}

#[derive(Debug)]
pub struct CompUnit {
    pub items: Vec<CompUnitItem>,
}

#[derive(Debug, Clone)]
pub struct FuncDef {
    pub func_type: Type,
    pub ident: String,
    pub params: Vec<(Type, String, Option<Vec<AExp>>)>,
    pub block: Block,
}

#[derive(Debug, Clone)]
pub struct Block {
    pub items: Vec<BlockItem>,
}

#[derive(Debug, Clone)]
pub enum BlockItem {
    Stmt(Stmt),
    Decl(Decl),
}

#[derive(Debug, Clone)]
pub enum Stmt {
    Ret(Option<AExp>),
    Asgn(Asgn),
    Exp(Option<AExp>),
    Block(Block),
    If(AExp, Box<Stmt>, Option<Box<Stmt>>),
    While(AExp, Box<Stmt>),
    Break,
    Continue,
}
