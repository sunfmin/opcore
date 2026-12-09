//! Items as the Core gives and takes them: the SDK v0.4.1 model (`types.go`),
//! with the Core's own field names. JSON exists only between opcore and the
//! Core; what the Core sends that these structs do not name (websites,
//! files, a field's details) is kept in `Kept` and sent back on a write.
//!
//! The vault holds one item, whichever tool wrote it; in `op item get
//! --format json` the same item reads:
//!
//! | here | `op` |
//! |---|---|
//! | `ItemField::title` | field `label` |
//! | `FieldType::Text` / `Concealed` | field `type` `STRING` / `CONCEALED` |
//! | `Item::notes` | the field with `purpose: NOTES` (`notesPlain`) |
//! | `ItemSection::title` | section `label` |
//! | `ItemField::section_id` | field `section.id` |
use serde::{Deserialize, Serialize};

/// An item of the vault, as the Core answers it.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub id: String,
    pub title: String,
    pub category: Category,
    pub vault_id: String,
    /// Raised by 1Password on each write.
    pub version: u32,
    pub tags: Vec<String>,
    /// `op`'s field with `purpose: NOTES`.
    pub notes: String,
    pub fields: Vec<ItemField>,
    pub sections: Vec<ItemSection>,
    /// RFC 3339, as the Core gives it.
    pub created_at: String,
    pub updated_at: String,
    #[serde(flatten)]
    pub kept: Kept,
}

/// A field of an item.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemField {
    pub id: String,
    /// `op`'s `label`.
    pub title: String,
    /// The section it is in; `op`'s `section.id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section_id: Option<String>,
    pub field_type: FieldType,
    pub value: String,
    #[serde(flatten)]
    pub kept: Kept,
}

/// A section of an item.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemSection {
    pub id: String,
    /// `op`'s `label`.
    pub title: String,
}

/// What an item is made from: the SDK's `ItemCreateParams`, for a create
/// or an edit, without the vault (the Client's).
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ItemParams {
    pub category: Category,
    pub title: String,
    // Left out when empty, as the SDK's `omitempty` does.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<ItemField>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sections: Vec<ItemSection>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub notes: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

/// One item of a listing: no field, no value.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Listed {
    pub id: String,
    pub title: String,
    pub tags: Vec<String>,
    /// RFC 3339. A listing carries no version: this is what changes on a write.
    pub updated_at: String,
}

/// What the Core sent that opcore does not read, given back as it came.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Kept(serde_json::Map<String, serde_json::Value>);

/// `op`'s `type`: `Text` is `STRING`, `Concealed` is `CONCEALED`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FieldType {
    #[default]
    Text,
    Concealed,
    CreditCardType,
    CreditCardNumber,
    Phone,
    Url,
    Totp,
    Email,
    Reference,
    SshKey,
    Menu,
    MonthYear,
    Address,
    Date,
    #[serde(other)]
    Unsupported,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Category {
    Login,
    #[default]
    SecureNote,
    CreditCard,
    CryptoWallet,
    Identity,
    Password,
    Document,
    ApiCredentials,
    BankAccount,
    Database,
    DriverLicense,
    Email,
    MedicalRecord,
    Membership,
    OutdoorLicense,
    Passport,
    Rewards,
    Router,
    Server,
    SshKey,
    SocialSecurityNumber,
    SoftwareLicense,
    Person,
    #[serde(other)]
    Unsupported,
}

// No value or notes in a Debug line (CLAUDE.md: no secret in a log line).
impl std::fmt::Debug for Item {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Item")
            .field("id", &self.id)
            .field("title", &self.title)
            .field("category", &self.category)
            .field("version", &self.version)
            .field("tags", &self.tags)
            .field("fields", &self.fields)
            .field("sections", &self.sections)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for ItemField {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ItemField")
            .field("id", &self.id)
            .field("title", &self.title)
            .field("section_id", &self.section_id)
            .field("field_type", &self.field_type)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for ItemParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ItemParams")
            .field("title", &self.title)
            .field("fields", &self.fields)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// An item as the Core answered `ItemsGetAll`, taken from contract.sh's
    /// run on `sesame-scratch` (values are the script's own).
    pub const ANSWER: &str = include_str!("../tests/fixtures/item.json");

    #[test]
    fn the_cores_item_comes_back_unchanged() {
        let item: Item = serde_json::from_str(ANSWER).unwrap();
        assert!(item.fields.iter().any(|f| f.field_type == FieldType::Text));
        assert!(
            item.fields
                .iter()
                .any(|f| f.field_type == FieldType::Concealed)
        );
        assert!(item.fields.iter().any(|f| f.section_id.is_some()));
        assert!(!item.notes.is_empty());
        let back: Value = serde_json::to_value(&item).unwrap();
        assert_eq!(back, serde_json::from_str::<Value>(ANSWER).unwrap());
    }

    #[test]
    fn an_unknown_type_or_category_reads_as_unsupported() {
        let f: ItemField =
            serde_json::from_str(r#"{"id":"a","title":"a","fieldType":"Hologram","value":""}"#)
                .unwrap();
        assert_eq!(f.field_type, FieldType::Unsupported);
        let c: Category = serde_json::from_str(r#""Spaceship""#).unwrap();
        assert_eq!(c, Category::Unsupported);
    }

    #[test]
    fn params_are_the_sdks_create_params() {
        let p = ItemParams {
            title: "t".into(),
            fields: vec![ItemField {
                id: "f".into(),
                title: "F".into(),
                section_id: Some("s".into()),
                field_type: FieldType::Concealed,
                value: "v".into(),
                kept: Kept::default(),
            }],
            sections: vec![ItemSection {
                id: "s".into(),
                title: "S".into(),
            }],
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_value(&p).unwrap(),
            serde_json::json!({"category":"SecureNote","title":"t",
                "fields":[{"id":"f","title":"F","sectionId":"s","fieldType":"Concealed","value":"v"}],
                "sections":[{"id":"s","title":"S"}]})
        );
    }

    #[test]
    fn debug_shows_no_value_and_no_notes() {
        let mut item: Item = serde_json::from_str(ANSWER).unwrap();
        item.notes = "NOTES-SECRET".into();
        item.fields[0].value = "VALUE-SECRET".into();
        let d = format!("{item:?}");
        assert!(!d.contains("SECRET"), "{d}");
        assert!(d.contains(&item.id) && d.contains(&item.title), "{d}");
        assert!(d.contains(&format!("version: {}", item.version)), "{d}");
        let params = ItemParams {
            title: "TITLE".into(),
            notes: "NOTES-SECRET".into(),
            fields: item.fields.clone(),
            ..Default::default()
        };
        let d = format!("{params:?}");
        assert!(!d.contains("SECRET"), "{d}");
        assert!(
            d.contains("TITLE") && d.contains(&item.fields[0].title),
            "{d}"
        );
    }
}
