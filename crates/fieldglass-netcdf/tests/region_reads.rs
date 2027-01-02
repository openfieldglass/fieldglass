//! A region read is the whole-variable read cut to the region (#939).
//!
//! `NetcdfReader::decode_region_raw` reads only what a region needs: a classic
//! variable's runs, a chunked dataset's overlapping chunks, the runs of a
//! contiguous one. The whole-variable decode reads everything and was the only
//! path before, so it is the oracle here: for every variable of every committed
//! fixture, random regions read on their own must equal the same regions cut
//! out of the whole decode — raw, with the fill and missing sentinels masked,
//! and physical, with the CF scale and offset applied — and a plane read must
//! equal the plane `extract_plane` picks out of the whole.
//!
//! The fixtures cover every chunk index the reader walks (v1 and v2 B-trees,
//! fixed and extensible arrays, implicit, single chunk), ragged edge chunks,
//! unstored chunks read as the fill value, every filter, contiguous and compact
//! storage, and classic fixed and record variables in all three versions.

use std::ops::Range;

use fieldglass_core::array::ArraySource;
use fieldglass_core::cf::extract_plane;
use fieldglass_core::testing::{Copying, Recording};
use fieldglass_core::{ByteRange, ByteSource, FieldglassError};
use fieldglass_netcdf::{FetchPlan, NetcdfArrays, NetcdfReader};

/// Every NetCDF and HDF5 file under `tests/fixtures`, embedded so the test runs
/// where files cannot be opened (the `wasm32` target). `every_fixture_is_listed`
/// keeps the list whole.
const FIXTURES: &[(&str, &[u8])] = &[
    (
        "cf_packed_data.nc",
        include_bytes!("fixtures/cf_packed_data.nc"),
    ),
    (
        "cf_projected_mappings.nc",
        include_bytes!("fixtures/cf_projected_mappings.nc"),
    ),
    (
        "cfgrib_lambert_winds.nc",
        include_bytes!("fixtures/cfgrib_lambert_winds.nc"),
    ),
    (
        "ersst_v5_187001_cdf1.nc",
        include_bytes!("fixtures/ersst_v5_187001_cdf1.nc"),
    ),
    (
        "ersst_v5_187001_cdf2.nc",
        include_bytes!("fixtures/ersst_v5_187001_cdf2.nc"),
    ),
    (
        "ersst_v5_187001_cdf5.nc",
        include_bytes!("fixtures/ersst_v5_187001_cdf5.nc"),
    ),
    (
        "fill_only_at_field_cap.nc",
        include_bytes!("fixtures/fill_only_at_field_cap.nc"),
    ),
    (
        "fill_only_past_field_cap.nc",
        include_bytes!("fixtures/fill_only_past_field_cap.nc"),
    ),
    (
        "goes_geostationary_classic.nc",
        include_bytes!("fixtures/goes_geostationary_classic.nc"),
    ),
    (
        "goes16_abi_cmip.nc",
        include_bytes!("fixtures/goes16_abi_cmip.nc"),
    ),
    (
        "goes_geostationary.nc",
        include_bytes!("fixtures/goes_geostationary.nc"),
    ),
    (
        "goes_geostationary_metres.nc",
        include_bytes!("fixtures/goes_geostationary_metres.nc"),
    ),
    (
        "h5py_default_fill.h5",
        include_bytes!("fixtures/h5py_default_fill.h5"),
    ),
    (
        "h5py_many_empty_strings.h5",
        include_bytes!("fixtures/h5py_many_empty_strings.h5"),
    ),
    (
        "h5py_string_attributes.h5",
        include_bytes!("fixtures/h5py_string_attributes.h5"),
    ),
    (
        "hdf5_btree_in_two_roles.h5",
        include_bytes!("fixtures/hdf5_btree_in_two_roles.h5"),
    ),
    (
        "hdf5_btree_k_sb1.h5",
        include_bytes!("fixtures/hdf5_btree_k_sb1.h5"),
    ),
    (
        "hdf5_btree_k_sb2.h5",
        include_bytes!("fixtures/hdf5_btree_k_sb2.h5"),
    ),
    (
        "hdf5_btree_v2_wide_count.h5",
        include_bytes!("fixtures/hdf5_btree_v2_wide_count.h5"),
    ),
    (
        "hdf5_btreev2_multilevel.h5",
        include_bytes!("fixtures/hdf5_btreev2_multilevel.h5"),
    ),
    (
        "hdf5_child_indirect.h5",
        include_bytes!("fixtures/hdf5_child_indirect.h5"),
    ),
    (
        "hdf5_chunk_past_ceiling.h5",
        include_bytes!("fixtures/hdf5_chunk_past_ceiling.h5"),
    ),
    (
        "hdf5_chunk_past_field_cap.h5",
        include_bytes!("fixtures/hdf5_chunk_past_field_cap.h5"),
    ),
    (
        "hdf5_codec_bombs.h5",
        include_bytes!("fixtures/hdf5_codec_bombs.h5"),
    ),
    (
        "hdf5_committed_datatype.h5",
        include_bytes!("fixtures/hdf5_committed_datatype.h5"),
    ),
    (
        "hdf5_committed_datatype_latest.h5",
        include_bytes!("fixtures/hdf5_committed_datatype_latest.h5"),
    ),
    (
        "hdf5_committed_datatype_v1.h5",
        include_bytes!("fixtures/hdf5_committed_datatype_v1.h5"),
    ),
    (
        "hdf5_conflicting_chunk_records.h5",
        include_bytes!("fixtures/hdf5_conflicting_chunk_records.h5"),
    ),
    (
        "hdf5_conflicting_chunk_records_swapped.h5",
        include_bytes!("fixtures/hdf5_conflicting_chunk_records_swapped.h5"),
    ),
    (
        "hdf5_damaged_btree_v2_nodes.h5",
        include_bytes!("fixtures/hdf5_damaged_btree_v2_nodes.h5"),
    ),
    (
        "hdf5_damaged_chunk_arrays.h5",
        include_bytes!("fixtures/hdf5_damaged_chunk_arrays.h5"),
    ),
    (
        "hdf5_damaged_heap_blocks.h5",
        include_bytes!("fixtures/hdf5_damaged_heap_blocks.h5"),
    ),
    (
        "hdf5_damaged_shared_heap_block.h5",
        include_bytes!("fixtures/hdf5_damaged_shared_heap_block.h5"),
    ),
    (
        "hdf5_deep_group_chain.h5",
        include_bytes!("fixtures/hdf5_deep_group_chain.h5"),
    ),
    (
        "hdf5_deep_group_chain_float_attributes.h5",
        include_bytes!("fixtures/hdf5_deep_group_chain_float_attributes.h5"),
    ),
    (
        "hdf5_deep_group_chain_tracked.h5",
        include_bytes!("fixtures/hdf5_deep_group_chain_tracked.h5"),
    ),
    (
        "hdf5_deep_group_chain_unordered.h5",
        include_bytes!("fixtures/hdf5_deep_group_chain_unordered.h5"),
    ),
    (
        "hdf5_dense_attribute_scale.h5",
        include_bytes!("fixtures/hdf5_dense_attribute_scale.h5"),
    ),
    (
        "hdf5_dimension_lists.h5",
        include_bytes!("fixtures/hdf5_dimension_lists.h5"),
    ),
    (
        "hdf5_deep_group_chain_past_name_cap.h5",
        include_bytes!("fixtures/hdf5_deep_group_chain_past_name_cap.h5"),
    ),
    (
        "hdf5_duplicate_chunk_records.h5",
        include_bytes!("fixtures/hdf5_duplicate_chunk_records.h5"),
    ),
    (
        "hdf5_empty_earliest.h5",
        include_bytes!("fixtures/hdf5_empty_earliest.h5"),
    ),
    (
        "hdf5_ea_chunk_index.h5",
        include_bytes!("fixtures/hdf5_ea_chunk_index.h5"),
    ),
    (
        "hdf5_ea_filtered.h5",
        include_bytes!("fixtures/hdf5_ea_filtered.h5"),
    ),
    (
        "hdf5_external_storage.h5",
        include_bytes!("fixtures/hdf5_external_storage.h5"),
    ),
    (
        "hdf5_fixed_array_huge_count.h5",
        include_bytes!("fixtures/hdf5_fixed_array_huge_count.h5"),
    ),
    (
        "hdf5_fixed_point_precision.h5",
        include_bytes!("fixtures/hdf5_fixed_point_precision.h5"),
    ),
    (
        "hdf5_fletcher32.h5",
        include_bytes!("fixtures/hdf5_fletcher32.h5"),
    ),
    (
        "hdf5_filtered_link_heap.h5",
        include_bytes!("fixtures/hdf5_filtered_link_heap.h5"),
    ),
    (
        "hdf5_float16.h5",
        include_bytes!("fixtures/hdf5_float16.h5"),
    ),
    (
        "hdf5_float_offset_attributes.h5",
        include_bytes!("fixtures/hdf5_float_offset_attributes.h5"),
    ),
    (
        "hdf5_float_offset_slots.h5",
        include_bytes!("fixtures/hdf5_float_offset_slots.h5"),
    ),
    (
        "hdf5_hard_linked_dense_attributes.h5",
        include_bytes!("fixtures/hdf5_hard_linked_dense_attributes.h5"),
    ),
    (
        "hdf5_huge_link_name.h5",
        include_bytes!("fixtures/hdf5_huge_link_name.h5"),
    ),
    (
        "hdf5_huge_only_heaps.h5",
        include_bytes!("fixtures/hdf5_huge_only_heaps.h5"),
    ),
    (
        "hdf5_implicit_index.h5",
        include_bytes!("fixtures/hdf5_implicit_index.h5"),
    ),
    (
        "hdf5_local_heap_short.h5",
        include_bytes!("fixtures/hdf5_local_heap_short.h5"),
    ),
    (
        "hdf5_local_heap_unterminated.h5",
        include_bytes!("fixtures/hdf5_local_heap_unterminated.h5"),
    ),
    (
        "hdf5_mask_attributes.h5",
        include_bytes!("fixtures/hdf5_mask_attributes.h5"),
    ),
    (
        "hdf5_mask_attributes_shared.h5",
        include_bytes!("fixtures/hdf5_mask_attributes_shared.h5"),
    ),
    (
        "hdf5_no_userblock_earliest.h5",
        include_bytes!("fixtures/hdf5_no_userblock_earliest.h5"),
    ),
    (
        "hdf5_no_userblock_latest.h5",
        include_bytes!("fixtures/hdf5_no_userblock_latest.h5"),
    ),
    (
        "hdf5_off_grid_chunk_record.h5",
        include_bytes!("fixtures/hdf5_off_grid_chunk_record.h5"),
    ),
    (
        "hdf5_outside_chunk_record.h5",
        include_bytes!("fixtures/hdf5_outside_chunk_record.h5"),
    ),
    (
        "hdf5_non_coord_prefix.h5",
        include_bytes!("fixtures/hdf5_non_coord_prefix.h5"),
    ),
    (
        "hdf5_null_dataspace_scale.h5",
        include_bytes!("fixtures/hdf5_null_dataspace_scale.h5"),
    ),
    (
        "hdf5_oversized_chunk.h5",
        include_bytes!("fixtures/hdf5_oversized_chunk.h5"),
    ),
    (
        "hdf5_paged_extensible_array.h5",
        include_bytes!("fixtures/hdf5_paged_extensible_array.h5"),
    ),
    (
        "hdf5_paged_fixed_array.h5",
        include_bytes!("fixtures/hdf5_paged_fixed_array.h5"),
    ),
    (
        "hdf5_phony_beside_scales.h5",
        include_bytes!("fixtures/hdf5_phony_beside_scales.h5"),
    ),
    (
        "hdf5_phony_dims.h5",
        include_bytes!("fixtures/hdf5_phony_dims.h5"),
    ),
    (
        "hdf5_phony_groups.h5",
        include_bytes!("fixtures/hdf5_phony_groups.h5"),
    ),
    (
        "hdf5_phony_join_rules.h5",
        include_bytes!("fixtures/hdf5_phony_join_rules.h5"),
    ),
    (
        "hdf5_phony_unordered_links.h5",
        include_bytes!("fixtures/hdf5_phony_unordered_links.h5"),
    ),
    (
        "hdf5_shared_attribute_storage.h5",
        include_bytes!("fixtures/hdf5_shared_attribute_storage.h5"),
    ),
    (
        "hdf5_shared_budget.h5",
        include_bytes!("fixtures/hdf5_shared_budget.h5"),
    ),
    (
        "hdf5_shared_budget_declined.h5",
        include_bytes!("fixtures/hdf5_shared_budget_declined.h5"),
    ),
    (
        "hdf5_shared_chunk_records.h5",
        include_bytes!("fixtures/hdf5_shared_chunk_records.h5"),
    ),
    (
        "hdf5_shared_chunk_records_masks.h5",
        include_bytes!("fixtures/hdf5_shared_chunk_records_masks.h5"),
    ),
    (
        "hdf5_shared_chunk_records_sizes.h5",
        include_bytes!("fixtures/hdf5_shared_chunk_records_sizes.h5"),
    ),
    (
        "hdf5_shared_continuation.h5",
        include_bytes!("fixtures/hdf5_shared_continuation.h5"),
    ),
    (
        "hdf5_shared_group_name.h5",
        include_bytes!("fixtures/hdf5_shared_group_name.h5"),
    ),
    (
        "hdf5_shared_huge_attribute.h5",
        include_bytes!("fixtures/hdf5_shared_huge_attribute.h5"),
    ),
    (
        "hdf5_shared_link_storage.h5",
        include_bytes!("fixtures/hdf5_shared_link_storage.h5"),
    ),
    (
        "hdf5_shared_local_heap.h5",
        include_bytes!("fixtures/hdf5_shared_local_heap.h5"),
    ),
    (
        "hdf5_shared_snod.h5",
        include_bytes!("fixtures/hdf5_shared_snod.h5"),
    ),
    ("hdf5_sohm.h5", include_bytes!("fixtures/hdf5_sohm.h5")),
    (
        "hdf5_sohm_declined.h5",
        include_bytes!("fixtures/hdf5_sohm_declined.h5"),
    ),
    (
        "hdf5_sizes_o4_l8.h5",
        include_bytes!("fixtures/hdf5_sizes_o4_l8.h5"),
    ),
    (
        "hdf5_sizes_o8_l4.h5",
        include_bytes!("fixtures/hdf5_sizes_o8_l4.h5"),
    ),
    (
        "hdf5_sizes_v3_o2_l2.h5",
        include_bytes!("fixtures/hdf5_sizes_v3_o2_l2.h5"),
    ),
    (
        "hdf5_sizes_v3_o4_l4.h5",
        include_bytes!("fixtures/hdf5_sizes_v3_o4_l4.h5"),
    ),
    (
        "hdf5_soft_links_earliest.h5",
        include_bytes!("fixtures/hdf5_soft_links_earliest.h5"),
    ),
    (
        "hdf5_soft_links_latest.h5",
        include_bytes!("fixtures/hdf5_soft_links_latest.h5"),
    ),
    (
        "hdf5_lz4_chunks.h5",
        include_bytes!("fixtures/hdf5_lz4_chunks.h5"),
    ),
    (
        "hdf5_lz4_first_chunk_skipped.h5",
        include_bytes!("fixtures/hdf5_lz4_first_chunk_skipped.h5"),
    ),
    (
        "hdf5_optional_filter_listing.h5",
        include_bytes!("fixtures/hdf5_optional_filter_listing.h5"),
    ),
    (
        "hdf5_scale_offset_listing.h5",
        include_bytes!("fixtures/hdf5_scale_offset_listing.h5"),
    ),
    ("hdf5_szip.h5", include_bytes!("fixtures/hdf5_szip.h5")),
    (
        "hdf5_szip2_cross_le.h5",
        include_bytes!("fixtures/hdf5_szip2_cross_le.h5"),
    ),
    (
        "hdf5_szip2_h5repack.h5",
        include_bytes!("fixtures/hdf5_szip2_h5repack.h5"),
    ),
    (
        "hdf5_szip_growth.h5",
        include_bytes!("fixtures/hdf5_szip_growth.h5"),
    ),
    (
        "hdf5_szip_hand.h5",
        include_bytes!("fixtures/hdf5_szip_hand.h5"),
    ),
    (
        "hdf5_szip_hostile.h5",
        include_bytes!("fixtures/hdf5_szip_hostile.h5"),
    ),
    (
        "hdf5_szip_long_stream.h5",
        include_bytes!("fixtures/hdf5_szip_long_stream.h5"),
    ),
    (
        "hdf5_userblock_earliest.h5",
        include_bytes!("fixtures/hdf5_userblock_earliest.h5"),
    ),
    (
        "hdf5_userblock_latest.h5",
        include_bytes!("fixtures/hdf5_userblock_latest.h5"),
    ),
    (
        "hdf5_v1_symboltable.h5",
        include_bytes!("fixtures/hdf5_v1_symboltable.h5"),
    ),
    (
        "hdf5_v2_btree_index.h5",
        include_bytes!("fixtures/hdf5_v2_btree_index.h5"),
    ),
    (
        "hdf5_v2_linkinfo.h5",
        include_bytes!("fixtures/hdf5_v2_linkinfo.h5"),
    ),
    (
        "hdf5_v4_chunk_index.h5",
        include_bytes!("fixtures/hdf5_v4_chunk_index.h5"),
    ),
    (
        "hdf5_virtual_dataset.h5",
        include_bytes!("fixtures/hdf5_virtual_dataset.h5"),
    ),
    ("hdf5_zstd.h5", include_bytes!("fixtures/hdf5_zstd.h5")),
    (
        "hdf5_zstd_wide_window.h5",
        include_bytes!("fixtures/hdf5_zstd_wide_window.h5"),
    ),
    (
        "mirs_swath_n21.nc",
        include_bytes!("fixtures/mirs_swath_n21.nc"),
    ),
    (
        "missing_value_classic.nc",
        include_bytes!("fixtures/missing_value_classic.nc"),
    ),
    (
        "missing_value_nc4.nc",
        include_bytes!("fixtures/missing_value_nc4.nc"),
    ),
    (
        "multi_missing_value_classic.nc",
        include_bytes!("fixtures/multi_missing_value_classic.nc"),
    ),
    (
        "multi_missing_value_netcdf4.nc",
        include_bytes!("fixtures/multi_missing_value_netcdf4.nc"),
    ),
    (
        "nan_sentinel_classic.nc",
        include_bytes!("fixtures/nan_sentinel_classic.nc"),
    ),
    (
        "nan_sentinel_netcdf4.nc",
        include_bytes!("fixtures/nan_sentinel_netcdf4.nc"),
    ),
    (
        "netcdf4_bzip2_chunks.nc",
        include_bytes!("fixtures/netcdf4_bzip2_chunks.nc"),
    ),
    (
        "netcdf4_damaged_text.nc",
        include_bytes!("fixtures/netcdf4_damaged_text.nc"),
    ),
    (
        "netcdf4_default_fill.nc",
        include_bytes!("fixtures/netcdf4_default_fill.nc"),
    ),
    (
        "netcdf4_dimscale.nc",
        include_bytes!("fixtures/netcdf4_dimscale.nc"),
    ),
    (
        "netcdf4_group_layouts.nc",
        include_bytes!("fixtures/netcdf4_group_layouts.nc"),
    ),
    (
        "netcdf4_grouped.nc",
        include_bytes!("fixtures/netcdf4_grouped.nc"),
    ),
    (
        "netcdf4_hdf5_dummy.nc",
        include_bytes!("fixtures/netcdf4_hdf5_dummy.nc"),
    ),
    (
        "netcdf4_large_sparse.nc",
        include_bytes!("fixtures/netcdf4_large_sparse.nc"),
    ),
    (
        "netcdf4_huge_attributes.nc",
        include_bytes!("fixtures/netcdf4_huge_attributes.nc"),
    ),
    (
        "netcdf4_multidim_coordinate.nc",
        include_bytes!("fixtures/netcdf4_multidim_coordinate.nc"),
    ),
    (
        "netcdf4_multidim_coordinate_dupdimid.nc",
        include_bytes!("fixtures/netcdf4_multidim_coordinate_dupdimid.nc"),
    ),
    (
        "netcdf4_multidim_coordinate_unnamed.nc",
        include_bytes!("fixtures/netcdf4_multidim_coordinate_unnamed.nc"),
    ),
    (
        "netcdf4_narrowed_sentinel.nc",
        include_bytes!("fixtures/netcdf4_narrowed_sentinel.nc"),
    ),
    (
        "netcdf4_non_coord_named_dims.nc",
        include_bytes!("fixtures/netcdf4_non_coord_named_dims.nc"),
    ),
    (
        "netcdf4_nug_byte.nc",
        include_bytes!("fixtures/netcdf4_nug_byte.nc"),
    ),
    (
        "netcdf4_phony_creation_order.nc",
        include_bytes!("fixtures/netcdf4_phony_creation_order.nc"),
    ),
    (
        "netcdf4_phony_name_taken.nc",
        include_bytes!("fixtures/netcdf4_phony_name_taken.nc"),
    ),
    (
        "netcdf4_phony_name_taken_ahead.nc",
        include_bytes!("fixtures/netcdf4_phony_name_taken_ahead.nc"),
    ),
    (
        "netcdf4_phony_name_taken_by_child.nc",
        include_bytes!("fixtures/netcdf4_phony_name_taken_by_child.nc"),
    ),
    (
        "netcdf4_phony_name_taken_in_child.nc",
        include_bytes!("fixtures/netcdf4_phony_name_taken_in_child.nc"),
    ),
    (
        "netcdf4_phony_name_taken_same_length.nc",
        include_bytes!("fixtures/netcdf4_phony_name_taken_same_length.nc"),
    ),
    (
        "netcdf4_phony_past_dimids.nc",
        include_bytes!("fixtures/netcdf4_phony_past_dimids.nc"),
    ),
    (
        "netcdf4_phony_scale_first_axis.nc",
        include_bytes!("fixtures/netcdf4_phony_scale_first_axis.nc"),
    ),
    (
        "netcdf4_string_attributes.nc",
        include_bytes!("fixtures/netcdf4_string_attributes.nc"),
    ),
    (
        "netcdf4_string_coordinate.nc",
        include_bytes!("fixtures/netcdf4_string_coordinate.nc"),
    ),
    (
        "netcdf4_string_lists.nc",
        include_bytes!("fixtures/netcdf4_string_lists.nc"),
    ),
    (
        "netcdf4_unlimited_left_out_nofill.nc",
        include_bytes!("fixtures/netcdf4_unlimited_left_out_nofill.nc"),
    ),
    (
        "netcdf4_unlimited_left_out_unread_list.nc",
        include_bytes!("fixtures/netcdf4_unlimited_left_out_unread_list.nc"),
    ),
    (
        "netcdf4_unlimited_left_out_variable.nc",
        include_bytes!("fixtures/netcdf4_unlimited_left_out_variable.nc"),
    ),
    (
        "netcdf4_unlimited_longer_variable.nc",
        include_bytes!("fixtures/netcdf4_unlimited_longer_variable.nc"),
    ),
    (
        "netcdf4_unlimited_scale_extents.nc",
        include_bytes!("fixtures/netcdf4_unlimited_scale_extents.nc"),
    ),
    (
        "netcdf4_unread_axes.nc",
        include_bytes!("fixtures/netcdf4_unread_axes.nc"),
    ),
    (
        "netcdf4_unsigned.nc",
        include_bytes!("fixtures/netcdf4_unsigned.nc"),
    ),
    (
        "netcdf4_unsigned_unwritten.nc",
        include_bytes!("fixtures/netcdf4_unsigned_unwritten.nc"),
    ),
    (
        "netcdf4_unsupported_type.nc",
        include_bytes!("fixtures/netcdf4_unsupported_type.nc"),
    ),
    (
        "netcdf_default_fill_cdf5.nc",
        include_bytes!("fixtures/netcdf_default_fill_cdf5.nc"),
    ),
    (
        "netcdf_classic_dummy.nc",
        include_bytes!("fixtures/netcdf_classic_dummy.nc"),
    ),
    (
        "netcdf_narrowed_sentinel_classic.nc",
        include_bytes!("fixtures/netcdf_narrowed_sentinel_classic.nc"),
    ),
    (
        "netcdf_nug_byte_classic.nc",
        include_bytes!("fixtures/netcdf_nug_byte_classic.nc"),
    ),
    (
        "netcdf_nug_byte_listed_classic.nc",
        include_bytes!("fixtures/netcdf_nug_byte_listed_classic.nc"),
    ),
    (
        "netcdf_unsigned_classic.nc",
        include_bytes!("fixtures/netcdf_unsigned_classic.nc"),
    ),
    (
        "netcdf_unsigned_unwritten_classic.nc",
        include_bytes!("fixtures/netcdf_unsigned_unwritten_classic.nc"),
    ),
    (
        "netcdf_values_no_degrees.nc",
        include_bytes!("fixtures/netcdf_values_no_degrees.nc"),
    ),
    (
        "non_finite_coordinates.nc",
        include_bytes!("fixtures/non_finite_coordinates.nc"),
    ),
    (
        "netcdf_numeric_calendar.nc",
        include_bytes!("fixtures/netcdf_numeric_calendar.nc"),
    ),
    (
        "numrecs_huge_cdf1.nc",
        include_bytes!("fixtures/numrecs_huge_cdf1.nc"),
    ),
    (
        "numrecs_huge_cdf5.nc",
        include_bytes!("fixtures/numrecs_huge_cdf5.nc"),
    ),
    (
        "numrecs_streaming_cdf1.nc",
        include_bytes!("fixtures/numrecs_streaming_cdf1.nc"),
    ),
    (
        "numrecs_streaming_cdf5.nc",
        include_bytes!("fixtures/numrecs_streaming_cdf5.nc"),
    ),
    (
        "numrecs_streaming_partial_cdf1.nc",
        include_bytes!("fixtures/numrecs_streaming_partial_cdf1.nc"),
    ),
    (
        "numrecs_streaming_partial_cdf5.nc",
        include_bytes!("fixtures/numrecs_streaming_partial_cdf5.nc"),
    ),
    (
        "oisst_avhrr_v2.nc",
        include_bytes!("fixtures/oisst_avhrr_v2.nc"),
    ),
    (
        "record_mixed_cdf1.nc",
        include_bytes!("fixtures/record_mixed_cdf1.nc"),
    ),
    (
        "record_single_short_cdf1.nc",
        include_bytes!("fixtures/record_single_short_cdf1.nc"),
    ),
    (
        "record_single_short_cdf2.nc",
        include_bytes!("fixtures/record_single_short_cdf2.nc"),
    ),
    (
        "record_single_short_cdf5.nc",
        include_bytes!("fixtures/record_single_short_cdf5.nc"),
    ),
    (
        "record_single_ubyte_cdf5.nc",
        include_bytes!("fixtures/record_single_ubyte_cdf5.nc"),
    ),
    (
        "rtofs_tripolar_arctic.nc",
        include_bytes!("fixtures/rtofs_tripolar_arctic.nc"),
    ),
    (
        "rtofs_tripolar_fold.nc",
        include_bytes!("fixtures/rtofs_tripolar_fold.nc"),
    ),
    (
        "string_array_cf_attributes.nc",
        include_bytes!("fixtures/string_array_cf_attributes.nc"),
    ),
    (
        "text_byte_range_classic.nc",
        include_bytes!("fixtures/text_byte_range_classic.nc"),
    ),
    (
        "text_byte_range_netcdf4.nc",
        include_bytes!("fixtures/text_byte_range_netcdf4.nc"),
    ),
    (
        "text_sentinel_cdf5.nc",
        include_bytes!("fixtures/text_sentinel_cdf5.nc"),
    ),
    (
        "text_sentinel_netcdf4.nc",
        include_bytes!("fixtures/text_sentinel_netcdf4.nc"),
    ),
    ("wrf_lambert.nc", include_bytes!("fixtures/wrf_lambert.nc")),
    (
        "wrf_lambert_winds.nc",
        include_bytes!("fixtures/wrf_lambert_winds.nc"),
    ),
    ("wrf_latlon.nc", include_bytes!("fixtures/wrf_latlon.nc")),
    (
        "wrf_mercator.nc",
        include_bytes!("fixtures/wrf_mercator.nc"),
    ),
    ("wrf_polar.nc", include_bytes!("fixtures/wrf_polar.nc")),
];

/// The most elements a variable may have for its whole decode to stand as the
/// oracle. `netcdf4_large_sparse.nc` declares 124,588,800, which decoded whole
/// is gigabytes; reading it in parts is what this file is about, and
/// `a_variable_too_large_to_read_whole_reads_in_parts` checks it against the
/// values it was written with instead.
const WHOLE_DECODE_LIMIT: u64 = 1 << 24;

/// Whether the whole decode of `shape` is small enough to be the oracle.
fn affordable(shape: &[u64]) -> bool {
    shape.iter().product::<u64>() <= WHOLE_DECODE_LIMIT
}

/// Random regions drawn per variable, besides the whole one and the corners.
/// A variable of a few elements has few regions to draw, and the three
/// `shared_chunk_records` fixtures each inflate a 64 MB chunk per read, so
/// those draw [`REGIONS_PER_SMALL_VARIABLE`].
const REGIONS_PER_VARIABLE: usize = 24;
/// Random regions drawn for a variable of at most [`SMALL_VARIABLE`] elements.
const REGIONS_PER_SMALL_VARIABLE: usize = 4;
/// The element count at or under which a variable is small.
const SMALL_VARIABLE: u64 = 16;

/// SplitMix64: a fixed seed, so a failure names a region that reproduces.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A non-empty range inside `0..extent`, or `0..0` for an empty axis.
    fn range(&mut self, extent: u64) -> Range<u64> {
        if extent == 0 {
            return 0..0;
        }
        let a = self.next() % extent;
        let b = self.next() % extent;
        a.min(b)..a.max(b) + 1
    }
}

/// `region` cut out of a whole variable of `shape`, one element at a time: the
/// oracle is written without the block copy the reader places chunks with, so
/// a fault in that copy cannot hide on both sides.
fn cut(whole: &[Option<f64>], shape: &[u64], region: &[Range<u64>]) -> Vec<Option<f64>> {
    (0..whole.len() as u64)
        .filter_map(|i| {
            let mut rest = i;
            let inside = (0..shape.len()).rev().all(|d| {
                let at = rest % shape[d];
                rest /= shape[d];
                region[d].contains(&at)
            });
            inside.then(|| whole[i as usize])
        })
        .collect()
}

/// Bit-for-bit, so a `NaN` value compares equal to itself and a `-0.0` does not
/// pass for a `0.0`.
fn bits(values: &[Option<f64>]) -> Vec<Option<u64>> {
    values.iter().map(|v| v.map(f64::to_bits)).collect()
}

/// The regions checked for a variable of `shape`: the whole, each corner cell,
/// and random boxes.
fn regions(shape: &[u64], rng: &mut Rng) -> Vec<Vec<Range<u64>>> {
    let mut out = vec![shape.iter().map(|&n| 0..n).collect::<Vec<_>>()];
    if shape.iter().all(|&n| n > 0) {
        out.push(shape.iter().map(|_| 0..1).collect());
        out.push(shape.iter().map(|&n| n - 1..n).collect());
    }
    let draws = if shape.iter().product::<u64>() <= SMALL_VARIABLE {
        REGIONS_PER_SMALL_VARIABLE
    } else {
        REGIONS_PER_VARIABLE
    };
    for _ in 0..draws {
        out.push(shape.iter().map(|&n| rng.range(n)).collect());
    }
    out
}

#[test]
fn a_region_read_is_the_whole_read_cut_to_the_region() {
    regions_are_whole_reads_cut(|_, bytes| NetcdfReader::from_bytes(bytes.to_vec()));
}

/// The same property over a source read by range (#950): every read a copy,
/// so nothing can lean on borrowing the whole file, and the identity a
/// transport would name rather than one taken from the buffer.
#[test]
fn a_region_read_over_a_ranged_source_is_the_whole_read_cut_to_the_region() {
    // Every fixture that opens from a buffer opens by range too, so the loop
    // below skips none the owned run compares.
    for &(name, bytes) in FIXTURES {
        assert_eq!(
            NetcdfReader::from_source(Copying::new(bytes.to_vec(), name)).is_ok(),
            NetcdfReader::from_bytes(bytes.to_vec()).is_ok(),
            "{name}"
        );
    }
    regions_are_whole_reads_cut(|name, bytes| {
        NetcdfReader::from_source(Copying::new(bytes.to_vec(), name))
    });
}

/// For every variable of every fixture, opened by `open`: random regions
/// equal the whole decode cut to them.
fn regions_are_whole_reads_cut<S: ByteSource>(
    open: impl Fn(&str, &[u8]) -> Result<NetcdfReader<S>, FieldglassError>,
) {
    let mut rng = Rng(939);
    let mut compared = 0usize;
    let mut chunked_planes = 0usize;
    for &(name, bytes) in FIXTURES {
        let Ok(reader) = open(name, bytes) else {
            continue;
        };
        for index in 0.. {
            let Ok(shape) = reader.variable_shape(index) else {
                break;
            };
            if !affordable(&shape) {
                continue;
            }
            let whole = match reader.decode_variable_raw(index) {
                Ok(whole) => whole,
                Err(whole_err) => {
                    // What fails whole fails over the whole region too: the
                    // region path reads the same records and the same bytes.
                    let all: Vec<Range<u64>> = shape.iter().map(|&n| 0..n).collect();
                    assert!(
                        reader.decode_region_raw(index, &all).is_err(),
                        "{name} variable {index}: the whole read failed ({whole_err}) \
                         and the whole region read did not"
                    );
                    continue;
                }
            };
            for region in regions(&shape, &mut rng) {
                let got = reader
                    .decode_region_raw(index, &region)
                    .unwrap_or_else(|e| panic!("{name} variable {index} {region:?}: {e}"));
                assert_eq!(
                    bits(&got),
                    bits(&cut(&whole, &shape, &region)),
                    "{name} variable {index} {shape:?}, region {region:?}"
                );
                compared += 1;
            }
            if shape.len() >= 2 && whole.len() > 1 {
                chunked_planes += 1;
            }
        }
    }
    // Enough to mean something: every fixture contributes, most several
    // variables, each the whole, its corners and the random boxes.
    assert!(compared > 3000, "only {compared} regions compared");
    assert!(
        chunked_planes > 40,
        "only {chunked_planes} multi-axis variables"
    );
}

/// The same through the array seam, in physical units: `read_region_physical`
/// over a region equals the variable's CF unpack of the whole decode, cut.
#[test]
fn a_physical_region_read_is_the_physical_whole_cut_to_the_region() {
    let mut rng = Rng(9390);
    let mut scaled = 0usize;
    for &(name, bytes) in FIXTURES {
        let Ok(reader) = NetcdfReader::from_bytes(bytes.to_vec()) else {
            continue;
        };
        let Ok(arrays) = NetcdfArrays::open(reader) else {
            continue;
        };
        for var in &arrays.view().vars {
            let index = var.decode_index;
            let shape = arrays.reader().variable_shape(index).expect("shape");
            if !affordable(&shape) {
                continue;
            }
            let Ok(physical) = arrays.reader().decode_variable_physical(index) else {
                continue;
            };
            let array = var.name().trim_start_matches('/').to_string();
            if var.unpack(&[Some(1.0)]) != [Some(1.0)] {
                scaled += 1;
            }
            for region in regions(&shape, &mut rng) {
                let got = arrays
                    .read_region_physical(&array, &region)
                    .unwrap_or_else(|e| panic!("{name} `{array}` {region:?}: {e}"));
                assert_eq!(
                    bits(&got),
                    bits(&cut(&physical, &shape, &region)),
                    "{name} `{array}` {shape:?}, region {region:?}"
                );
            }
        }
    }
    // The packed fixtures (GOES, `cf_packed_data`, OISST) put a scale or an
    // offset under test, not only the identity.
    assert!(scaled >= 3, "only {scaled} scaled variables");
}

/// `decode_plane` reads one plane through the region path, and equals the
/// plane `extract_plane` picks out of the whole decode, unpacked — for every
/// pair of axes, either way round, at a random index of every other axis.
#[test]
fn a_plane_read_is_the_plane_of_the_whole() {
    let mut rng = Rng(93_900);
    let mut planes = 0usize;
    for &(name, bytes) in FIXTURES {
        let Ok(reader) = NetcdfReader::from_bytes(bytes.to_vec()) else {
            continue;
        };
        let Ok(view) = reader.view() else {
            continue;
        };
        for var in &view.vars {
            let index = var.decode_index;
            let shape = reader.variable_shape(index).expect("shape");
            if !affordable(&shape) {
                continue;
            }
            let Ok(whole) = reader.decode_variable_raw(index) else {
                continue;
            };
            let rank = shape.len();
            if rank < 2 || shape.contains(&0) {
                continue;
            }
            for y in 0..rank {
                for x in 0..rank {
                    if x == y {
                        continue;
                    }
                    let fixed: Vec<usize> =
                        shape.iter().map(|&n| (rng.next() % n) as usize).collect();
                    let want =
                        var.unpack(&extract_plane(&whole, &shape, y, x, &fixed).expect("extract"));
                    let got = reader
                        .decode_plane(var, y, x, &fixed)
                        .unwrap_or_else(|e| panic!("{name} {} y={y} x={x}: {e}", var.name()));
                    assert_eq!(
                        bits(&got),
                        bits(&want),
                        "{name} {} {shape:?} y={y} x={x} fixed={fixed:?}",
                        var.name()
                    );
                    planes += 1;
                }
            }
        }
    }
    assert!(planes > 100, "only {planes} planes compared");
}

/// `bytes` opened afresh over a recording source, so no chunk an earlier
/// read decompressed is held: the plan `plan` asks for, then the read `read`
/// makes, with the batches it prefetched (the empty ones dropped: a chunked
/// read of a region no stored chunk overlaps hands over an empty batch) and
/// the ranges it read after its batch.
#[allow(clippy::type_complexity)]
fn plan_then_read(
    bytes: &[u8],
    plan: impl FnOnce(&NetcdfReader<Recording<Vec<u8>>>) -> Result<FetchPlan, FieldglassError>,
    read: impl FnOnce(&NetcdfReader<Recording<Vec<u8>>>) -> Result<Vec<Option<f64>>, FieldglassError>,
) -> (
    Result<FetchPlan, FieldglassError>,
    Result<Vec<Option<f64>>, FieldglassError>,
    Vec<Vec<ByteRange>>,
    Vec<ByteRange>,
) {
    let reader = NetcdfReader::from_source(Recording::new(bytes.to_vec())).expect("opened before");
    let plan = plan(&reader);
    reader.source().clear();
    let result = read(&reader);
    let batches = reader
        .source()
        .prefetches()
        .into_iter()
        .filter(|b| !b.is_empty())
        .collect();
    (plan, result, batches, reader.source().reads_after_batch())
}

/// The fetch plan of the whole variable and of regions of it is the one
/// batch the read prefetches, and the read reads nothing outside it (#2059),
/// for every variable of every fixture. Where the plan is refused, so is the
/// read, before it fetches.
///
/// A read lists the variable's attributes for `_FillValue` and
/// `missing_value` before its data, and the plan does too: on
/// `hdf5_btree_in_two_roles.h5` and `hdf5_shared_huge_attribute.h5` both are
/// refused there. A read refused before it fetches what it planned fails
/// this test, named with its error.
#[test]
fn a_fetch_plan_is_the_batch_the_read_fetches() {
    let mut rng = Rng(2059);
    let (mut planned, mut fetched) = (0usize, 0usize);
    let mut refused_first = std::collections::BTreeSet::new();
    for &(name, bytes) in FIXTURES {
        let Ok(reader) = NetcdfReader::from_bytes(bytes.to_vec()) else {
            continue;
        };
        for index in 0.. {
            let shape = match reader.variable_shape(index) {
                Ok(shape) => shape,
                // A dataset the reader leaves out for its datatype has no
                // shape to plan by; past the last, or on a file whose listing
                // is refused, every index fails.
                Err(FieldglassError::UnsupportedSection(_)) => continue,
                Err(_) => break,
            };
            if !affordable(&shape) {
                continue;
            }
            // The whole variable, then the whole, a corner and two random
            // boxes as regions.
            let mut checks: Vec<Option<Vec<Range<u64>>>> = vec![None];
            checks.extend(regions(&shape, &mut rng).into_iter().take(4).map(Some));
            for region in checks {
                let what = format!("{name} variable {index} {region:?}");
                let (plan, read, batches, reads) = match &region {
                    None => plan_then_read(
                        bytes,
                        |r| r.fetch_plan(index),
                        |r| r.decode_variable_raw(index),
                    ),
                    Some(region) => plan_then_read(
                        bytes,
                        |r| r.region_fetch_plan(index, region),
                        |r| r.decode_region_raw(index, region),
                    ),
                };
                let plan = match plan {
                    Ok(plan) => plan,
                    Err(e) => {
                        assert!(
                            read.is_err(),
                            "{what}: the plan is refused ({e}), the read not"
                        );
                        assert!(batches.is_empty(), "{what}: refused, yet fetched");
                        continue;
                    }
                };
                if let Err(e) = &read
                    && batches.is_empty()
                    && !plan.is_empty()
                {
                    refused_first.insert(format!("{what}: {e}"));
                    continue;
                }
                if plan.is_empty() {
                    assert!(batches.is_empty(), "{what}: {batches:?}");
                } else {
                    assert_eq!(batches, [plan.ranges().to_vec()], "{what}");
                    fetched += 1;
                }
                assert!(
                    reads.iter().all(|r| plan.ranges().contains(r)),
                    "{what}: read {reads:?} outside the plan"
                );
                planned += 1;
            }
        }
    }
    assert_eq!(
        refused_first,
        std::collections::BTreeSet::new(),
        "reads refused before fetching what they plan"
    );
    assert!(planned > 500, "only {planned} plans compared");
    assert!(fetched > 300, "only {fetched} plans fetched anything");
}

/// A region is checked against the variable before anything is read.
// `vec![0..1]` is a region of one axis, not a mistyped `Vec` of its values.
#[allow(clippy::single_range_in_vec_init)]
#[test]
fn a_region_outside_the_variable_is_refused() {
    let reader = NetcdfReader::from_bytes(
        FIXTURES
            .iter()
            .find(|(n, _)| *n == "hdf5_v2_btree_index.h5")
            .expect("listed")
            .1
            .to_vec(),
    )
    .expect("opens");
    let index = (0..)
        .find(|&i| reader.variable_shape(i).is_ok_and(|s| s.len() == 2))
        .expect("a 2-D dataset");
    let shape = reader.variable_shape(index).unwrap();
    let past = shape[1] + 1;
    for region in [vec![0..1], vec![0..1, 0..past], vec![0..1, 0..1, 0..1]] {
        assert!(
            reader.decode_region_raw(index, &region).is_err(),
            "{region:?} of {shape:?}"
        );
    }
    // An empty range selects nothing and is not an error.
    assert_eq!(
        reader.decode_region_raw(index, &[1..1, 0..1]).unwrap(),
        Vec::<Option<f64>>::new()
    );
}

/// The list above names every NetCDF and HDF5 file in `tests/fixtures`, so a
/// fixture added later is under this test without anyone remembering.
#[cfg(not(target_family = "wasm"))]
#[test]
fn every_fixture_is_listed() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let mut on_disk: Vec<String> = std::fs::read_dir(dir)
        .expect("fixtures directory")
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.ends_with(".nc") || n.ends_with(".h5"))
        .collect();
    on_disk.sort();
    let mut listed: Vec<String> = FIXTURES.iter().map(|(n, _)| (*n).to_string()).collect();
    listed.sort();
    assert_eq!(listed, on_disk);
}

/// A variable far past what can be decoded whole reads in parts, each the
/// values it was written with: its two stored planes, and the fill value,
/// masked, wherever no chunk was stored.
#[test]
fn a_variable_too_large_to_read_whole_reads_in_parts() {
    let bytes = FIXTURES
        .iter()
        .find(|(n, _)| *n == "netcdf4_large_sparse.nc")
        .expect("listed")
        .1;
    let reader = NetcdfReader::from_bytes(bytes.to_vec()).expect("opens");
    let view = reader.view().expect("view");
    let var = view.vars.iter().find(|v| v.name() == "t2m").expect("t2m");
    let index = var.decode_index;
    let shape = reader.variable_shape(index).expect("shape");
    assert_eq!(shape, [120, 721, 1440]);
    assert!(!affordable(&shape));

    // Row `j` of a stored plane holds the latitude rounded to a whole degree,
    // half to even as numpy rounds.
    let row = |j: u64| (90.0 - j as f64 * 0.25).round_ties_even();
    for (step, offset) in [(7u64, 0.0), (119, 100.0)] {
        let plane = reader
            .decode_plane(var, 1, 2, &[step as usize, 0, 0])
            .expect("a stored plane");
        assert_eq!(plane.len(), 721 * 1440);
        for j in [0u64, 1, 2, 6, 359, 360, 361, 720] {
            for i in [0u64, 1, 719, 1439] {
                assert_eq!(
                    plane[(j * 1440 + i) as usize],
                    Some(row(j) + offset),
                    "step {step} row {j} column {i}"
                );
            }
        }
    }
    // An unstored plane is the fill value, which the CF mask removes.
    let empty = reader
        .decode_plane(var, 1, 2, &[0, 0, 0])
        .expect("an unstored plane");
    assert!(empty.iter().all(Option::is_none));
    // Raw, the fill value is the variable's own `_FillValue` and is masked too.
    let raw = reader
        .decode_region_raw(index, &[3..4, 10..11, 0..4])
        .expect("raw");
    assert_eq!(raw, [None; 4]);
    // A time series through a stored and an unstored plane, along the
    // variable's longest stride.
    let series = reader
        .decode_region_raw(index, &[0..120, 360..361, 5..6])
        .expect("a time series");
    for (t, v) in series.iter().enumerate() {
        let want = match t {
            7 => Some(0.0),
            119 => Some(100.0),
            _ => None,
        };
        assert_eq!(*v, want, "time {t}");
    }
}

/// A Fixed Array index whose entry count matches a 131072 x 131072 grid of
/// 1 x 1 chunks, 2^34 entries, with its checksums intact. A region read meets
/// no whole-variable budget, so the reader used to size its record list from
/// that count, 687 GB, and abort; the chunk grid is now refused past the cap
/// the B-tree walk holds its records to, before anything is sized (#939
/// review).
#[test]
fn a_fixed_array_counting_more_chunks_than_an_index_may_hold_is_refused() {
    let bytes = FIXTURES
        .iter()
        .find(|(n, _)| *n == "hdf5_fixed_array_huge_count.h5")
        .expect("listed")
        .1;
    let reader = NetcdfReader::from_bytes(bytes.to_vec()).expect("opens");
    let index = (0..)
        .find(|&i| {
            reader
                .variable_shape(i)
                .is_ok_and(|s| s == [131_072, 131_072])
        })
        .expect("the patched dataset");
    for region in [[0..1, 0..7], [5..6, 0..131_072], [131_071..131_072, 9..10]] {
        let err = reader
            .decode_region_raw(index, &region)
            .expect_err("the index is refused, not allocated");
        assert!(refused_hostile_count(&err.to_string()), "{region:?}: {err}");
        assert!(matches!(err.kind(), FieldglassError::Parse(_)), "{err:?}");
    }
    // The whole variable meets the whole-variable budget first. Its extent
    // is the damaged one, so neither refusal calls the file fine (#2508).
    let whole = reader
        .decode_variable_raw(index)
        .expect_err("2^34 values are refused");
    assert!(
        whole
            .to_string()
            .contains("A smaller region may read. The file may be fine, or it may be damaged."),
        "{whole}"
    );
}

/// The refusal a 2^34-entry Fixed Array meets in a 2,188-byte file: its
/// 128 GiB of entries run past the end of the file, which is damage, checked
/// before the chunk grid meets the cap (#2508). On a 32-bit target the entry
/// count itself comes first, as it does not fit the address space. Either is
/// an error rather than an allocation.
fn refused_hostile_count(message: &str) -> bool {
    message.contains("Fixed Array data block runs past end of file")
        || (cfg!(target_pointer_width = "32")
            && message.contains("17179869184 does not fit this target's address space"))
}

/// The same index over a source that declares a terabyte: its entries fit,
/// and its count agrees with its grid, so nothing in it shows damage, and the
/// grid past the cap is a limit of this reader that names the count the file
/// states (#2508).
#[cfg(target_pointer_width = "64")]
#[test]
fn a_well_formed_fixed_array_past_the_grid_cap_is_a_limit() {
    use fieldglass_core::array::ArrayError;
    use fieldglass_core::testing::Declared;
    let bytes = FIXTURES
        .iter()
        .find(|(n, _)| *n == "hdf5_fixed_array_huge_count.h5")
        .expect("listed")
        .1;
    let source = Declared::new(bytes, 1 << 40);
    let reader = NetcdfReader::from_source(&source).expect("opens");
    let index = (0..)
        .find(|&i| {
            reader
                .variable_shape(i)
                .is_ok_and(|s| s == [131_072, 131_072])
        })
        .expect("the patched dataset");
    let err = reader
        .decode_region_raw(index, &[0..1, 0..7])
        .expect_err("past the grid cap");
    assert!(
        matches!(
            err.kind(),
            FieldglassError::Array(ArrayError::ListingMayBeTooLarge {
                limit: 1_048_576,
                stated: Some(17_179_869_184),
                ..
            })
        ),
        "{err:?}"
    );
    assert!(
        err.to_string().starts_with(
            "this file has more than 1048576 chunks in one HDF5 Fixed Array chunk index \
             (it states 17179869184), which is more than this reader holds at once. The \
             file may be fine, or it may be damaged."
        ),
        "{err}"
    );
}
