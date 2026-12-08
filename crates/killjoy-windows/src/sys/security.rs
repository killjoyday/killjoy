//! The current user's identity, and named pipe instances only that user may
//! open. `killjoy-api` works out the pipe's name and access rule as strings;
//! this turns the rule into the security descriptor Windows wants.

use std::ffi::c_void;
use std::io;

use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use windows::core::{HSTRING, PWSTR};
use windows::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, HLOCAL};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
    TOKEN_USER,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

fn os_error(error: windows::core::Error) -> io::Error {
    io::Error::other(error.message())
}

/// The security identifier of the account this process runs as, in its
/// string form (`S-1-5-21-…`).
pub fn current_user_sid() -> io::Result<String> {
    // SAFETY: the token handle is opened and closed here. The buffer is
    // made of `u64`s so that it is aligned for the `TOKEN_USER` Windows
    // writes at its start, and is as long as Windows asked for. The SID
    // pointer inside it is only used while the buffer is alive, and the
    // string Windows allocates for us is freed after it is copied.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).map_err(os_error)?;
        let mut length = 0u32;
        // The first call only reports the size needed.
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut length);
        let mut buffer = vec![0u64; (length as usize).div_ceil(8).max(1)];
        let read = GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr().cast::<c_void>()),
            length,
            &mut length,
        );
        let _ = CloseHandle(token);
        read.map_err(os_error)?;
        let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut text).map_err(os_error)?;
        let sid = text.to_string();
        LocalFree(Some(HLOCAL(text.0.cast())));
        sid.map_err(io::Error::other)
    }
}

/// A security descriptor allocated by Windows, freed when dropped.
struct Descriptor(PSECURITY_DESCRIPTOR);

// SAFETY: the descriptor is a block of memory this value alone owns; it
// isn't tied to the thread that allocated it.
unsafe impl Send for Descriptor {}

impl Descriptor {
    fn pointer(&self) -> *mut c_void {
        self.0 .0
    }
}

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: the pointer came from
        // `ConvertStringSecurityDescriptorToSecurityDescriptorW`, which
        // allocates with `LocalAlloc`, and is freed only here.
        unsafe { LocalFree(Some(HLOCAL(self.0 .0))) };
    }
}

fn descriptor(sddl: &str) -> io::Result<Descriptor> {
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: the string is a valid wide string for the length of the
    // call, and `descriptor` is where the call puts its allocation.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            &HSTRING::from(sddl),
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )
    }
    .map_err(os_error)?;
    Ok(Descriptor(descriptor))
}

/// Makes the instances of the pipe `name` for `killjoy_api::server::serve_pipe`:
/// each one can be opened only by the account this process runs as (not by
/// other users, and not from the network). The first must be the first
/// instance of that pipe on the machine, so it fails if anything else
/// already answers there.
pub fn user_only_instances(
    name: impl Into<String>,
) -> io::Result<impl FnMut(bool) -> io::Result<NamedPipeServer> + Send + 'static> {
    let name = name.into();
    let sid = current_user_sid()?;
    let sddl = killjoy_api::pipe::user_only_sddl(&sid)
        .ok_or_else(|| io::Error::other(format!("unexpected security identifier {sid}")))?;
    let descriptor = descriptor(&sddl)?;
    Ok(move |first: bool| {
        let mut attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.pointer(),
            bInheritHandle: false.into(),
        };
        // SAFETY: `attributes` is a valid SECURITY_ATTRIBUTES for the
        // length of the call, and the descriptor it points to is owned by
        // this closure. Windows copies the descriptor into the pipe.
        unsafe {
            ServerOptions::new()
                .first_pipe_instance(first)
                .reject_remote_clients(true)
                .create_with_security_attributes_raw(
                    &name,
                    (&mut attributes as *mut SECURITY_ATTRIBUTES).cast::<c_void>(),
                )
        }
    })
}

/// The access list of a pipe (or any kernel object), in SDDL, as Windows
/// reports it. For checking that the rule above was applied.
#[cfg(test)]
pub fn access_list_sddl(handle: std::os::windows::io::RawHandle) -> io::Result<String> {
    use windows::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo, SE_KERNEL_OBJECT,
    };
    use windows::Win32::Security::DACL_SECURITY_INFORMATION;

    // SAFETY: `handle` is a live handle owned by the caller. Windows
    // allocates the descriptor and the string; both are freed here after
    // the string is copied.
    unsafe {
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        GetSecurityInfo(
            HANDLE(handle),
            SE_KERNEL_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            None,
            None,
            Some(&mut descriptor),
        )
        .ok()
        .map_err(os_error)?;
        let descriptor = Descriptor(descriptor);
        let mut text = PWSTR::null();
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            descriptor.0,
            SDDL_REVISION_1,
            DACL_SECURITY_INFORMATION,
            &mut text,
            None,
        )
        .map_err(os_error)?;
        let sddl = text.to_string();
        LocalFree(Some(HLOCAL(text.0.cast())));
        sddl.map_err(io::Error::other)
    }
}

#[cfg(test)]
mod tests {
    use std::os::windows::io::AsRawHandle;
    use std::sync::Arc;
    use std::time::Duration;

    use killjoy_api::client::Client;
    use killjoy_api::server::serve_pipe;
    use killjoy_api::testing::FakeBackend;

    use super::*;

    fn test_pipe(tag: &str) -> String {
        format!(
            r"\\.\pipe\killjoy-windows-test-{}-{tag}",
            std::process::id()
        )
    }

    #[test]
    fn the_current_user_has_an_ordinary_sid() {
        let sid = current_user_sid().unwrap();
        assert!(sid.starts_with("S-1-5-"), "{sid}");
        assert!(killjoy_api::pipe::user_only_sddl(&sid).is_some());
    }

    #[tokio::test]
    async fn pipe_instances_admit_only_the_current_user() {
        let sid = current_user_sid().unwrap();
        let mut instances = user_only_instances(test_pipe("acl")).unwrap();
        let first = instances(true).unwrap();
        // One entry, for this account, and no inheritance from anywhere.
        assert_eq!(
            access_list_sddl(first.as_raw_handle()).unwrap(),
            format!("D:P(A;;GA;;;{sid})").replace("GA", "FA")
        );
        let second = instances(false).unwrap();
        assert_eq!(
            access_list_sddl(second.as_raw_handle()).unwrap(),
            access_list_sddl(first.as_raw_handle()).unwrap()
        );
    }

    #[tokio::test]
    async fn a_second_first_instance_is_refused() {
        let name = test_pipe("first");
        let mut ours = user_only_instances(name.clone()).unwrap();
        let _held = ours.first_instance();
        let mut theirs = user_only_instances(name).unwrap();
        assert!(theirs(true).is_err());
    }

    trait FirstInstance {
        fn first_instance(&mut self) -> NamedPipeServer;
    }

    impl<F: FnMut(bool) -> io::Result<NamedPipeServer>> FirstInstance for F {
        fn first_instance(&mut self) -> NamedPipeServer {
            self(true).unwrap()
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_api_is_served_over_the_restricted_pipe() {
        let name = test_pipe("api");
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(serve_pipe(
            user_only_instances(name.clone()).unwrap(),
            Arc::new(FakeBackend::new()),
            async move {
                let _ = stopped.await;
            },
        ));
        let client = Client::new(&name);
        let mut status = None;
        for _ in 0..200 {
            if let Ok(answer) = client.status().await {
                status = Some(answer);
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(status.is_some(), "the server never answered");
        client.rules().await.unwrap();
        stop.send(()).unwrap();
        server.await.unwrap().unwrap();
    }
}
