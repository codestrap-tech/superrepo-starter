macro_rules! ask_bill {
    () => {
        "Ask Bill"
    };
}

macro_rules! notebook {
    () => {
        "Notebook"
    };
}

mod activity;
pub mod app;
mod art;
pub mod ask;
pub mod assets;
mod bill_page;
mod home;
pub mod notebook;
mod plain_errors;
pub mod runtime;
pub mod sources;
pub mod transforms;
pub mod workbench;
