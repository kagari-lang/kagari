use crate::test_library;
use kagari_derive::KagariValue;

use kagari_contract::declarations::reference::ReferenceAccess;
use kagari_runtime::{
    error::RuntimeErrorKind,
    native::{
        builder::ModuleBuilder, declarations::MethodDecl, typed::loans::LoanContext, types::Type,
    },
};

#[derive(KagariValue)]
struct Player {
    hp: i32,
}

#[test]
fn ordinary_gc_structs_cannot_register_rust_receiver_loans() {
    let catalog = test_library::catalog();
    let mut module = ModuleBuilder::new("example::dto_loans", catalog).unwrap();
    let player = module.register_type::<Player>().unwrap();
    module
        .implement(player, |implementation| {
            implementation.inherent_impl(|methods| {
                let inspect = methods.define_method(
                    MethodDecl::instance("inspect")
                        .receiver_access(ReferenceAccess::Shared)
                        .returns(Type::i32()),
                )?;
                methods.bind(inspect, |_: &mut LoanContext<'_>, (player,): (&Player,)| {
                    Ok(player.hp)
                })?;
                let damage = methods.define_method(
                    MethodDecl::instance("damage")
                        .receiver_access(ReferenceAccess::Mutable)
                        .returns(Type::i32()),
                )?;
                methods.bind(
                    damage,
                    |_: &mut LoanContext<'_>, (player,): (&mut Player,)| {
                        player.hp -= 1;
                        Ok(player.hp)
                    },
                )
            })
        })
        .unwrap();
    let error = module.finish().unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::MetadataConflict);
    assert!(
        error
            .to_string()
            .contains("receiver loan requires native storage"),
        "{error}"
    );
}
