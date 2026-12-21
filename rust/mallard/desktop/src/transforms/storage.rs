use gpui_kit::{
    assets::IconName,
    component::{Icon, Sizable as _},
    *,
};
use mallard_protocol::transforms::Storage;

use crate::art::lab::{Lab, SizedLab};

pub(super) struct Product {
    pub logo: AnyElement,
    pub name: &'static str,
    pub compact: &'static str,
    pub location: String,
    pub format: Option<&'static str>,
}

pub(super) fn product(kind: &Storage, side: Pixels) -> Product {
    let brand = |lab| SizedLab(lab, side).into_any_element();
    let icon = |name: IconName| Icon::new(name).with_size(side).into_any_element();
    let (logo, name, compact, location, format) = match kind {
        Storage::R2 => (
            brand(Lab::Cloudflare),
            "Cloudflare R2",
            "Cloudflare R2",
            String::new(),
            None,
        ),
        Storage::Local => (
            icon(IconName::FolderOpen),
            "Local folder",
            "Local folder",
            String::new(),
            None,
        ),
        Storage::R2DataCatalog { target, namespace } => (
            brand(Lab::Cloudflare),
            "Cloudflare R2 Data Catalog",
            "Cloudflare Catalog",
            match target {
                Some(target) => format!("{target} / {namespace}"),
                None => namespace.clone(),
            },
            Some("Iceberg tables"),
        ),
        Storage::Glue { database } => (
            brand(Lab::Aws),
            "AWS Glue",
            "AWS Glue",
            database.clone(),
            Some("Iceberg tables on S3"),
        ),
    };
    Product {
        logo,
        name,
        compact,
        location,
        format,
    }
}
