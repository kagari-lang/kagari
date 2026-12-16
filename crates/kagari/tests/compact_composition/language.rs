//! Execute authored language witnesses through a stripped, independently linked image.
use kagari::engine::source::{SourceSession, export};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::CompactArtifact;
use kagari_runtime::compact::Engine;
use kagari_source::source::SourceFile;
use kagari_stdlib::portable;
use std::{fs, path::Path};

const FIXTURES: &[&str] = &[
    "array_operations/ordinary/range_values_iterate_lazily_and_preserve_integer_width.kgr",
    "associated_constants/defaults_overrides_and_generic_static_access_share_the_const_evaluator.kgr",
    "associated_constants/generic_impls_and_all_scalar_constant_types_execute.kgr",
    "associated_constants/inherited_constants_are_static_only.kgr",
    "associated_constants/required_constants_self_and_qualified_paths_are_checked__1.kgr",
    "associated_constants/required_constants_self_and_qualified_paths_are_checked__2.kgr",
    "associated_types/generic_implementations_normalize_nested_associated_types__1.kgr",
    "associated_types/generic_interface_conversion_checks_implementation_bounds__1.kgr",
    "associated_types/generic_interface_conversion_checks_implementation_bounds__2.kgr",
    "associated_types/qualified_projection_disambiguates_same_named_members.kgr",
    "associated_types/trait_inputs_and_associated_outputs_remain_distinct__1.kgr",
    "associated_types/trait_inputs_and_associated_outputs_remain_distinct__2.kgr",
    "callable_traits/callable_bounds_work_in_methods_and_where_clauses.kgr",
    "callable_traits/closures_and_objects_share_callable_bounds.kgr",
    "callable_traits/shared_constraint_operations_forward_and_survive_closure_capture.kgr",
    "callable_traits/shared_interface_methods_receive_callable_operations_for_closures_and_objects.kgr",
    "default_methods/bounded_generic_interface_default_forwards_its_constraint.kgr",
    "default_methods/default_body_calls_the_implementation_override_through_static_and_dynamic_dispatch.kgr",
    "default_methods/default_closures_and_bound_helpers_substitute_the_concrete_self_receiver.kgr",
    "default_methods/defaults_can_call_inherited_methods_and_use_associated_outputs.kgr",
    "default_methods/explicit_override_takes_precedence_over_the_default_body.kgr",
    "default_methods/generic_default_method_is_callable_through_one_interface_with_distinct_arguments.kgr",
    "default_methods/generic_implementations.kgr",
    "default_methods/generic_interface_default_forwards_its_binder_to_another_interface.kgr",
    "default_methods/generic_interface_default_preserves_nested_result_types.kgr",
    "default_methods/generic_interface_default_returns_a_closure_retaining_its_type_environment.kgr",
    "default_methods/generic_interface_keeps_trait_and_method_binders_distinct.kgr",
    "default_methods/generic_interface_override_and_inherited_default_preserve_gc_values.kgr",
    "default_methods/local_binders.kgr",
    "default_methods/shared_generic_method_calls_an_ordinary_generic_helper.kgr",
    "default_methods/shared_generic_method_constructs_a_typed_list_result.kgr",
    "default_methods/shared_generic_methods_construct_nominal_values.kgr",
    "default_methods/shared_helpers_forward_bounds_and_retain_nested_types.kgr",
    "default_methods/shared_interface_tables_supply_receiver_bound_operations.kgr",
    "instantiation/array_and_branch_context_execute_with_selected_branch_side_effects.kgr",
    "instantiation/binary_context_preserves_constructor_inference_and_left_to_right_evaluation.kgr",
    "instantiation/caller_binders_and_trait_self_supply_constructor_context.kgr",
    "instantiation/constructor_members_propagate_context_in_source_order.kgr",
    "instantiation/explicit_enum_arguments_execute_with_distinct_concrete_layouts.kgr",
    "instantiation/explicit_returns_execute_without_a_synthetic_unit_result.kgr",
    "instantiation/explicit_struct_arguments_emit_distinct_phantom_layouts.kgr",
    "instantiation/generic_calls_propagate_result_and_preceding_argument_context.kgr",
    "instantiation/generic_negation_forwards_checked_trait_and_output_bounds.kgr",
    "instantiation/partial_constructor_member_context_executes_for_structs_and_enums.kgr",
    "instantiation/partially_inferred_parameters_preserve_independent_constructor_context.kgr",
    "instantiation/recursive_comparable_bounds_execute_for_nominal_and_call_arguments.kgr",
    "instantiation/trait_calls_use_checked_parameter_context.kgr",
    "never/never_calls_branches_and_generic_arguments.kgr",
    "never/never_closures_and_loop_joins.kgr",
    "standard_traits/arrays_compare_contents_through_selected_element_operations.kgr",
    "standard_traits/custom_comparisons_short_circuit_without_identity_shortcuts.kgr",
    "standard_traits/custom_equality_composes_and_enum_overrides_variant_checks.kgr",
    "standard_traits/explicit_formatting_uses_normal_static_dispatch.kgr",
    "iteration_traits/ordinary/derived_iterable_satisfies_nested_impl_bounds.kgr",
    "iteration_traits/ordinary/for_evaluates_source_and_conversion_once_and_stops_next_at_break.kgr",
    "iteration_traits/ordinary/generic_iterator_bound_also_supplies_for_and_nested_associated_outputs.kgr",
    "iteration_traits/ordinary/lazy_adapters_do_not_prefetch_or_fuse_resumable_sources.kgr",
    "conversion_traits/hash-collection-construction-reuses-custom-keys-and-last-value-wins.kgr",
    "type_inference/expected_collection_types_constrain_sources_and_callbacks.kgr",
    "numeric_operations/ordinary/fixed_width_bits_and_shifts.kgr",
    "numeric_operations/ordinary/generic_bitwise_static_dispatch.kgr",
    "numeric_operations/ordinary/numeric_casts_match_const_and_runtime_rules.kgr",
    "operator_traits/ordinary/applied_rhs_types_select_overloads_for_syntax_and_methods.kgr",
    "operator_traits/ordinary/arithmetic_protocols_have_rhs_and_associated_output.kgr",
    "operator_traits/ordinary/array_index_methods_use_the_actual_integer_argument.kgr",
    "operator_traits/ordinary/generic_arithmetic_impls_forward_operator_bounds.kgr",
    "operator_traits/ordinary/operator_operands_and_index_getters_evaluate_once_in_order.kgr",
    "operator_traits/ordinary/same_named_application_trait_does_not_replace_the_language_role.kgr",
    "operator_traits/ordinary/unary_protocols_support_generic_and_different_output_types.kgr",
    "operator_traits/ordinary/unordered_custom_comparisons_are_false_for_all_operators.kgr",
    "result_option/ordinary/constructors_patterns_and_nested_payloads_execute.kgr",
    "result_option/ordinary/explicit_error_conversion_and_propagation_preserve_payload_identity.kgr",
    "result_option/ordinary/payload_early_returns_and_closure_residual_inference_compose.kgr",
    "result_option/ordinary/propagation_converts_only_errors_through_from_bounds.kgr",
    "result_option/ordinary/propagation_evaluates_once_and_returns_only_from_the_nearest_function.kgr",
    "result_option/ordinary/variant_imports_aliases_and_or_patterns_resolve_semantically.kgr",
    "try_protocols/ordinary/bounded_try_and_from_residual_functions_keep_associated_outputs.kgr",
    "try_protocols/ordinary/control_flow_preserves_break_values_and_changes_the_success_type.kgr",
    "try_protocols/ordinary/source_enum_carriers_implement_the_same_protocol.kgr",
    "try_protocols/ordinary/source_struct_carriers_use_selected_methods_once.kgr",
    "trait_inheritance/all_routes/parent_associated_types_are_available_through_child_bounds_and_interfaces.kgr",
    "trait_inheritance/interpreter_routes/static_bounds_expose_transitive_parent_methods_and_deduplicate_diamonds.kgr",
    "trait_inheritance/encoded/dynamic_child_values_call_parent_methods_and_convert_to_parent_views.kgr",
    "trait_inheritance/direct/generic_parent_tables_are_compiled_before_upcasting.kgr",
];

fn run(session: &SourceSession, engine: &Engine, name: &str, text: &str) -> i32 {
    let cancel = CancellationToken::default();
    let checked = session
        .compile_source(SourceFile::new(format!("memory://language/{name}"), text))
        .unwrap_or_else(|error| panic!("{name}: source checking failed: {error:?}"));
    let artifact = export(&checked, Default::default())
        .unwrap_or_else(|error| panic!("{name}: artifact export failed: {error:?}"));
    let bytes = artifact
        .to_bytes(&cancel)
        .unwrap_or_else(|error| panic!("{name}: artifact encode failed: {error:?}"));
    let (product, attachment) = CompactArtifact::from_bytes(&bytes, &cancel)
        .unwrap_or_else(|error| panic!("{name}: artifact verification failed: {error:?}"))
        .into_parts();
    assert!(attachment.is_none(), "{name}");
    let program = engine
        .link(product, &cancel)
        .unwrap_or_else(|error| panic!("{name}: link failed: {error:?}"));
    program
        .runtime(Default::default())
        .run_entry(&cancel)
        .unwrap_or_else(|error| panic!("{name}: execution failed: {error:?}"))
        .scalar::<i32>()
        .expect("fixture main returns i32")
}

#[test]
fn authored_language_witnesses_keep_their_observable_results_after_export() {
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let engine = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine();
    let fixture_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/language");
    for name in FIXTURES {
        let text = fs::read_to_string(fixture_dir.join(name)).unwrap();
        assert_eq!(run(&session, &engine, name, &text), 42, "{name}");
    }
}

#[test]
fn byte_literals_and_multiline_strings_preserve_payload_across_line_endings() {
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let engine = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine();
    let bytes = include_str!(
        "../fixtures/language/array_operations/line_rules/byte_literals_preserve_payloads_fixed_types_and_line_rules.kgr"
    );
    let strings = include_str!(
        "../fixtures/language/string_interpolation/line_rules/raw_and_multiline_values_survive_source_artifacts_and_jit.kgr"
    );
    for (name, source) in [("byte-literals", bytes), ("multiline-strings", strings)] {
        let lf = source.replace("\r\n", "\n");
        for text in [lf.clone(), lf.replace('\n', "\r\n")] {
            assert_eq!(run(&session, &engine, name, &text), 42, "{name}");
        }
    }
}
