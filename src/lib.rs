pub mod chooser;
pub mod dialogs;
pub mod find;
pub mod folder;
pub mod gui;
pub mod items;
pub mod newfile;
pub mod ops;
pub mod places;
pub mod suggest;
pub mod thumbs;
pub mod trash;

pub use splash_remote as remote;
pub use splash_ui as ui;

pub const APP_ID: &str = "com.splashos.Files";
