//! Checking the user's password with PAM, by the rules in /etc/pam.d/kestrel-lock.

use gtk::glib;

const SERVICE: &str = "kestrel-lock";

/// Whether `password` is the password of the user the lock screen runs as. It can take a
/// while: PAM waits before it turns a wrong password down.
pub fn check(password: &str) -> bool {
    let mut authenticator = match pam::Authenticator::with_password(SERVICE) {
        Ok(authenticator) => authenticator,
        Err(err) => {
            eprintln!("kestrel-lock: cannot check the password: {err}");
            return false;
        }
    };
    let user = glib::user_name();
    authenticator
        .get_handler()
        .set_credentials(user.to_string_lossy(), password);
    authenticator.authenticate().is_ok()
}
