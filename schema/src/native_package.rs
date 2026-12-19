/// The name and exact version of a validated nominal schema package.
pub(crate) struct NativePackageIdentity<'a> {
    pub(crate) namespace: &'a str,
    pub(crate) name: &'a str,
    pub(crate) version: &'a str,
}

impl<'a> NativePackageIdentity<'a> {
    pub(crate) fn from_compiled(identity: &'a str) -> Self {
        let (base, version) = identity.split_once('@').expect("compiled identity");
        let (namespace, name) = base.split_once(':').expect("compiled namespace");
        Self {
            namespace,
            name,
            version,
        }
    }

    pub(crate) fn flat_name(&self) -> String {
        format!("{}-{}", self.namespace, self.name)
    }
}
