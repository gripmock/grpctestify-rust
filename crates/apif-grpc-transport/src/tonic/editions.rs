use anyhow::{Context, Result, bail};
use prost::Message;
use prost_types::{DescriptorProto, FieldDescriptorProto, FileDescriptorSet, OneofDescriptorProto};

#[derive(Clone, PartialEq, Message)]
struct RawDescriptorSet {
    #[prost(message, repeated, tag = "1")]
    file: Vec<RawFile>,
}

#[derive(Clone, PartialEq, Message)]
struct RawFile {
    #[prost(message, repeated, tag = "4")]
    messages: Vec<RawMessage>,
    #[prost(message, repeated, tag = "5")]
    enums: Vec<RawEnum>,
    #[prost(message, optional, tag = "8")]
    options: Option<RawOptions>,
    #[prost(int32, optional, tag = "14")]
    edition: Option<i32>,
}

#[derive(Clone, PartialEq, Message)]
struct RawMessage {
    #[prost(message, repeated, tag = "2")]
    fields: Vec<RawField>,
    #[prost(message, repeated, tag = "3")]
    nested_messages: Vec<RawMessage>,
    #[prost(message, repeated, tag = "4")]
    enums: Vec<RawEnum>,
    #[prost(message, optional, tag = "7")]
    options: Option<RawMessageOptions>,
}

#[derive(Clone, PartialEq, Message)]
struct RawEnum {
    #[prost(message, optional, tag = "3")]
    options: Option<RawEnumOptions>,
}

#[derive(Clone, PartialEq, Message)]
struct RawField {
    #[prost(message, optional, tag = "8")]
    options: Option<RawFieldOptions>,
}

#[derive(Clone, PartialEq, Message)]
struct RawFieldOptions {
    #[prost(message, optional, tag = "21")]
    features: Option<RawFeatures>,
}

#[derive(Clone, PartialEq, Message)]
struct RawMessageOptions {
    #[prost(message, optional, tag = "12")]
    features: Option<RawFeatures>,
}

#[derive(Clone, PartialEq, Message)]
struct RawEnumOptions {
    #[prost(message, optional, tag = "7")]
    features: Option<RawFeatures>,
}

#[derive(Clone, PartialEq, Message)]
struct RawOptions {
    #[prost(message, optional, tag = "50")]
    features: Option<RawFeatures>,
}

#[derive(Clone, PartialEq, Message)]
struct RawFeatures {
    #[prost(int32, optional, tag = "1")]
    field_presence: Option<i32>,
    #[prost(int32, optional, tag = "2")]
    enum_type: Option<i32>,
    #[prost(int32, optional, tag = "3")]
    repeated_field_encoding: Option<i32>,
    #[prost(int32, optional, tag = "4")]
    utf8_validation: Option<i32>,
    #[prost(int32, optional, tag = "5")]
    message_encoding: Option<i32>,
    #[prost(int32, optional, tag = "6")]
    json_format: Option<i32>,
    #[prost(int32, optional, tag = "9")]
    enforce_proto_limits: Option<i32>,
    #[prost(bytes = "vec", optional, tag = "1002")]
    go_features: Option<Vec<u8>>,
}

#[derive(Clone, Copy, Default)]
struct EffectiveFeatures {
    field_presence: Option<i32>,
    enum_type: Option<i32>,
    repeated_field_encoding: Option<i32>,
    utf8_validation: Option<i32>,
    message_encoding: Option<i32>,
    json_format: Option<i32>,
}

impl EffectiveFeatures {
    fn apply(&mut self, features: Option<&RawFeatures>) -> Result<()> {
        let Some(features) = features else {
            return Ok(());
        };
        if features.enforce_proto_limits.is_some() {
            bail!("Unsupported Protobuf Editions feature: enforce_proto_limits");
        }
        if let Some(go_features) = &features.go_features {
            validate_go_features(go_features)?;
        }
        if features.field_presence.is_some() {
            self.field_presence = features.field_presence;
        }
        if features.enum_type.is_some() {
            self.enum_type = features.enum_type;
        }
        if features.repeated_field_encoding.is_some() {
            self.repeated_field_encoding = features.repeated_field_encoding;
        }
        if features.utf8_validation.is_some() {
            self.utf8_validation = features.utf8_validation;
        }
        if features.message_encoding.is_some() {
            self.message_encoding = features.message_encoding;
        }
        if features.json_format.is_some() {
            self.json_format = features.json_format;
        }
        Ok(())
    }
}

fn validate_go_features(bytes: &[u8]) -> Result<()> {
    let mut offset = 0;
    while offset < bytes.len() {
        let key = read_varint(bytes, &mut offset)?;
        let tag = key >> 3;
        if key & 7 != 0 {
            bail!("Unsupported wire type for Go Editions feature field {tag}");
        }
        if !(1..=4).contains(&tag) {
            bail!("Unsupported Go Editions feature field {tag}");
        }
        let value = read_varint(bytes, &mut offset)?;
        match tag {
            1 if value > 1 => {
                bail!("Unsupported Go Editions feature: legacy_unmarshal_json_enum={value}");
            }
            2 if value > 3 => bail!("Unsupported Go Editions feature: api_level={value}"),
            3 if value > 3 => bail!("Unsupported Go Editions feature: strip_enum_prefix={value}"),
            4 if value > 2 => bail!("Unsupported Go Editions feature: optimize_mode={value}"),
            _ => {}
        }
    }
    Ok(())
}

fn read_varint(bytes: &[u8], offset: &mut usize) -> Result<u64> {
    let mut value = 0;
    for shift in (0..70).step_by(7) {
        let byte = *bytes
            .get(*offset)
            .context("Malformed Go Editions feature data")?;
        *offset += 1;
        if shift == 63 && byte > 1 {
            bail!("Malformed Go Editions feature data");
        }
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    bail!("Malformed Go Editions feature data")
}

pub(super) fn normalize_descriptor_set(bytes: &[u8]) -> Result<FileDescriptorSet> {
    let mut set = FileDescriptorSet::decode(bytes).context("Failed to decode descriptor set")?;
    let raw = RawDescriptorSet::decode(bytes).context("Failed to retain Editions feature data")?;
    if set.file.len() != raw.file.len() {
        bail!("Descriptor metadata does not match descriptor set");
    }

    for (file, raw_file) in set.file.iter_mut().zip(raw.file) {
        if file.syntax.as_deref() != Some("editions") {
            continue;
        }
        match raw_file.edition {
            Some(1000 | 1001) => {}
            Some(edition) => bail!("Unsupported Protobuf edition {edition}"),
            None => bail!("Editions descriptor is missing its edition value"),
        }

        file.syntax = Some("proto3".to_string());
        let mut features = EffectiveFeatures {
            field_presence: Some(1),
            enum_type: Some(1),
            repeated_field_encoding: Some(1),
            utf8_validation: Some(2),
            message_encoding: Some(1),
            json_format: Some(1),
        };
        features.apply(
            raw_file
                .options
                .as_ref()
                .and_then(|options| options.features.as_ref()),
        )?;
        if file.message_type.len() != raw_file.messages.len()
            || file.enum_type.len() != raw_file.enums.len()
        {
            bail!("Editions descriptor message metadata is incomplete");
        }
        validate_enums(&raw_file.enums, features)?;
        for (message, raw_message) in file.message_type.iter_mut().zip(&raw_file.messages) {
            normalize_message(message, raw_message, features)?;
        }
    }
    Ok(set)
}

fn normalize_message(
    message: &mut DescriptorProto,
    raw_message: &RawMessage,
    inherited: EffectiveFeatures,
) -> Result<()> {
    let mut features = inherited;
    features.apply(
        raw_message
            .options
            .as_ref()
            .and_then(|options| options.features.as_ref()),
    )?;
    if message.field.len() != raw_message.fields.len()
        || message.nested_type.len() != raw_message.nested_messages.len()
        || message.enum_type.len() != raw_message.enums.len()
    {
        bail!("Editions descriptor message metadata is incomplete");
    }
    if features.json_format != Some(1) {
        bail!("Unsupported Protobuf Editions feature: json_format=LEGACY_BEST_EFFORT");
    }

    let mut oneof_count = message.oneof_decl.len();
    let mut synthetic_oneofs = Vec::new();
    for (field, raw_field) in message.field.iter_mut().zip(&raw_message.fields) {
        if normalize_field(field, raw_field, features, &mut oneof_count)? {
            let base = format!("_{}", field.name.as_deref().unwrap_or("field"));
            let mut name = base.clone();
            let mut suffix = 0;
            while message
                .oneof_decl
                .iter()
                .chain(synthetic_oneofs.iter())
                .any(|oneof: &OneofDescriptorProto| oneof.name.as_deref() == Some(&name))
            {
                suffix += 1;
                name = format!("{base}_{suffix}");
            }
            synthetic_oneofs.push(OneofDescriptorProto {
                name: Some(name),
                ..Default::default()
            });
        }
    }
    message.oneof_decl.extend(synthetic_oneofs);
    validate_enums(&raw_message.enums, features)?;
    for (nested, raw_nested) in message
        .nested_type
        .iter_mut()
        .zip(&raw_message.nested_messages)
    {
        normalize_message(nested, raw_nested, features)?;
    }
    Ok(())
}

fn validate_enums(enums: &[RawEnum], inherited: EffectiveFeatures) -> Result<()> {
    for raw_enum in enums {
        let mut features = inherited;
        features.apply(
            raw_enum
                .options
                .as_ref()
                .and_then(|options| options.features.as_ref()),
        )?;
        if features.enum_type != Some(1) {
            bail!("Unsupported Protobuf Editions feature: enum_type=CLOSED");
        }
        if features.json_format != Some(1) {
            bail!("Unsupported Protobuf Editions feature: json_format=LEGACY_BEST_EFFORT");
        }
    }
    Ok(())
}

fn normalize_field(
    field: &mut FieldDescriptorProto,
    raw_field: &RawField,
    inherited: EffectiveFeatures,
    oneof_count: &mut usize,
) -> Result<bool> {
    let mut features = inherited;
    features.apply(
        raw_field
            .options
            .as_ref()
            .and_then(|options| options.features.as_ref()),
    )?;
    if features.enum_type != Some(1) {
        bail!("Unsupported Protobuf Editions feature: enum_type=CLOSED");
    }
    if features.utf8_validation != Some(2) {
        bail!("Unsupported Protobuf Editions feature: utf8_validation=NONE");
    }
    if features.message_encoding != Some(1) {
        bail!("Unsupported Protobuf Editions feature: message_encoding=DELIMITED");
    }
    if features.json_format != Some(1) {
        bail!("Unsupported Protobuf Editions feature: json_format=LEGACY_BEST_EFFORT");
    }
    if features.field_presence == Some(3) {
        bail!("Unsupported Protobuf Editions feature: field_presence=LEGACY_REQUIRED");
    }
    if features.repeated_field_encoding == Some(2)
        && field.label == Some(prost_types::field_descriptor_proto::Label::Repeated as i32)
    {
        if let Some(options) = &mut field.options {
            options.packed = Some(false);
        } else {
            field.options = Some(prost_types::FieldOptions {
                packed: Some(false),
                ..Default::default()
            });
        }
    }

    let repeated = field.label == Some(prost_types::field_descriptor_proto::Label::Repeated as i32);
    let message_or_group = matches!(
        field.r#type,
        Some(value)
            if value == prost_types::field_descriptor_proto::Type::Message as i32
                || value == prost_types::field_descriptor_proto::Type::Group as i32
    );
    if features.field_presence == Some(1)
        && !repeated
        && !message_or_group
        && field.oneof_index.is_none()
        && field.proto3_optional != Some(true)
    {
        field.oneof_index = Some(*oneof_count as i32);
        field.proto3_optional = Some(true);
        *oneof_count += 1;
        return Ok(true);
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::normalize_descriptor_set;
    use prost::Message;
    use prost::encoding::{WireType, encode_key, encode_varint};
    use prost_types::{DescriptorProto, FieldDescriptorProto, FileDescriptorProto};

    fn length_delimited_field(tag: u32, value: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        encode_key(tag, WireType::LengthDelimited, &mut bytes);
        encode_varint(value.len() as u64, &mut bytes);
        bytes.extend_from_slice(value);
        bytes
    }

    fn editions_descriptor_with_go_features(go_features: &[u8]) -> Vec<u8> {
        let features = length_delimited_field(1002, go_features);
        let options = length_delimited_field(50, &features);
        let mut file = length_delimited_field(8, &options);
        encode_key(14, WireType::Varint, &mut file);
        encode_varint(1000, &mut file);
        file.extend(length_delimited_field(12, b"editions"));
        length_delimited_field(1, &file)
    }

    #[test]
    fn go_codegen_features_do_not_reject_wire_compatible_descriptors() {
        let descriptor_set = editions_descriptor_with_go_features(&[]);
        let set = normalize_descriptor_set(&descriptor_set)
            .expect("Go-specific code generation features do not change the wire schema");
        assert_eq!(set.file[0].syntax.as_deref(), Some("proto3"));
    }

    #[test]
    fn known_go_codegen_feature_fields_are_accepted() {
        let mut go_features = Vec::new();
        encode_key(1, WireType::Varint, &mut go_features);
        encode_varint(1, &mut go_features);
        for (tag, value) in [(2, 3), (3, 2), (4, 1)] {
            encode_key(tag, WireType::Varint, &mut go_features);
            encode_varint(value, &mut go_features);
        }

        assert!(
            normalize_descriptor_set(&editions_descriptor_with_go_features(&go_features)).is_ok()
        );
    }

    #[test]
    fn unknown_go_codegen_feature_field_is_rejected() {
        let mut go_features = Vec::new();
        encode_key(5, WireType::Varint, &mut go_features);
        encode_varint(1, &mut go_features);

        let error = normalize_descriptor_set(&editions_descriptor_with_go_features(&go_features))
            .expect_err("unknown Go feature fields must not be discarded");
        assert!(
            error
                .to_string()
                .contains("Unsupported Go Editions feature field 5")
        );
    }

    #[test]
    fn unknown_go_codegen_feature_enum_value_is_rejected() {
        let mut go_features = Vec::new();
        encode_key(2, WireType::Varint, &mut go_features);
        encode_varint(4, &mut go_features);

        let error = normalize_descriptor_set(&editions_descriptor_with_go_features(&go_features))
            .expect_err("unknown Go feature enum values must not be discarded");
        assert!(
            error
                .to_string()
                .contains("Unsupported Go Editions feature: api_level=4")
        );
    }

    #[test]
    fn compiler_only_editions_features_do_not_reject_wire_compatible_descriptors() {
        let mut features = Vec::new();
        encode_key(7, WireType::Varint, &mut features);
        encode_varint(1, &mut features);
        features.extend(length_delimited_field(8, &[8, 2]));
        let options = length_delimited_field(50, &features);
        let mut file = FileDescriptorProto {
            name: Some("editions.proto".to_string()),
            package: Some("editions".to_string()),
            message_type: vec![DescriptorProto {
                name: Some("Example".to_string()),
                field: vec![FieldDescriptorProto {
                    name: Some("value".to_string()),
                    number: Some(1),
                    label: Some(prost_types::field_descriptor_proto::Label::Optional as i32),
                    r#type: Some(prost_types::field_descriptor_proto::Type::Int32 as i32),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            syntax: Some("editions".to_string()),
            ..Default::default()
        }
        .encode_to_vec();
        file.extend(length_delimited_field(8, &options));
        encode_key(14, WireType::Varint, &mut file);
        encode_varint(1001, &mut file);
        let descriptor_set = length_delimited_field(1, &file);

        let set = normalize_descriptor_set(&descriptor_set)
            .expect("compiler-only features do not change wire semantics");

        assert_eq!(set.file[0].syntax.as_deref(), Some("proto3"));
        assert!(set.file[0].message_type[0].field[0].proto3_optional == Some(true));
    }
}
