//! The org.freedesktop.FileManager1 service other apps call to show files, as Firefox
//! does for "Show in Folder".

use adw::prelude::*;
use gtk::gio;

const NAME: &str = "org.freedesktop.FileManager1";
const PATH: &str = "/org/freedesktop/FileManager1";
const INTERFACE: &str = r#"
<node>
  <interface name="org.freedesktop.FileManager1">
    <method name="ShowFolders">
      <arg type="as" name="URIs" direction="in"/>
      <arg type="s" name="StartupId" direction="in"/>
    </method>
    <method name="ShowItems">
      <arg type="as" name="URIs" direction="in"/>
      <arg type="s" name="StartupId" direction="in"/>
    </method>
    <method name="ShowItemProperties">
      <arg type="as" name="URIs" direction="in"/>
      <arg type="s" name="StartupId" direction="in"/>
    </method>
  </interface>
</node>"#;

pub fn serve(app: &adw::Application) {
    let Some(connection) = app.dbus_connection() else {
        return;
    };
    let info = gio::DBusNodeInfo::for_xml(INTERFACE)
        .ok()
        .and_then(|node| node.lookup_interface("org.freedesktop.FileManager1"));
    let Some(info) = info else {
        return;
    };
    let app = app.downgrade();
    let registered = connection
        .register_object(PATH, &info)
        .method_call(move |_, _, _, _, method, parameters, invocation| {
            let (uris, startup) = parameters
                .get::<(Vec<String>, String)>()
                .unwrap_or_default();
            let files: Vec<gio::File> = uris.iter().map(|uri| gio::File::for_uri(uri)).collect();
            if let Some(app) = app.upgrade() {
                match method {
                    "ShowFolders" => crate::window::open_folders(&app, &files, &startup),
                    "ShowItems" => crate::window::reveal(&app, &files, &startup),
                    "ShowItemProperties" => crate::window::show_properties(&app, &files, &startup),
                    _ => {}
                }
            }
            invocation.return_value(None);
        })
        .build();
    if let Err(err) = registered {
        eprintln!("kestrel-nest: cannot serve {NAME}: {err}");
        return;
    }
    // Owned for as long as Nest runs.
    gio::bus_own_name_on_connection(
        &connection,
        NAME,
        gio::BusNameOwnerFlags::ALLOW_REPLACEMENT | gio::BusNameOwnerFlags::REPLACE,
        |_, _| {},
        |_, _| {},
    );
}
