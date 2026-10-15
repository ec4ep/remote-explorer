use crate::{CryptoError, Domain, Scope};
use cpfs_core_types::{DeviceId, SyncItemId};
pub(crate) struct Reader<'a> {
    pub bytes: &'a [u8],
    pub offset: usize,
}
impl<'a> Reader<'a> {
    pub fn take(&mut self, size: usize) -> Result<&'a [u8], CryptoError> {
        let end = self.offset.checked_add(size).ok_or(CryptoError::Limit)?;
        let bytes = self
            .bytes
            .get(self.offset..end)
            .ok_or(CryptoError::Malformed)?;
        self.offset = end;
        Ok(bytes)
    }
    pub fn array<const N: usize>(&mut self) -> Result<[u8; N], CryptoError> {
        self.take(N)?.try_into().map_err(|_| CryptoError::Malformed)
    }
    pub fn byte(&mut self) -> Result<u8, CryptoError> {
        Ok(self.array::<1>()?[0])
    }
    pub fn u64(&mut self) -> Result<u64, CryptoError> {
        Ok(u64::from_be_bytes(self.array()?))
    }
}
pub(crate) fn encode_domain(domain: &Domain, out: &mut Vec<u8>) {
    out.extend(domain.root.as_bytes());
    match domain.scope {
        Scope::Fleet => {
            out.push(0);
            out.extend([0; 16]);
        }
        Scope::Item(item) => {
            out.push(1);
            out.extend(item.as_bytes());
        }
    }
    out.extend(domain.object);
    out.extend(domain.epoch.to_be_bytes());
    out.extend(domain.term.to_be_bytes());
    out.extend(domain.trust_n.to_be_bytes());
}
pub(crate) fn decode_domain(reader: &mut Reader<'_>) -> Result<Domain, CryptoError> {
    let root = DeviceId::from_bytes(reader.array()?);
    let tag = reader.byte()?;
    let item = reader.array()?;
    let scope = match tag {
        0 if item == [0; 16] => Scope::Fleet,
        1 => Scope::Item(SyncItemId::from_bytes(item)),
        _ => return Err(CryptoError::Malformed),
    };
    let domain = Domain {
        root,
        scope,
        object: reader.array()?,
        epoch: reader.u64()?,
        term: reader.u64()?,
        trust_n: reader.u64()?,
    };
    domain.validate()?;
    Ok(domain)
}
