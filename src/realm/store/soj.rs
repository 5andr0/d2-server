//! Shared Stone of Jordan sales. One hash key per realm partition retains the head,
//! unfinished cycle, original receipts by sale ID and cumulative walk epochs by sale number.
//! Neither a slow reader nor a retry has a time limit, so these fields do not expire.

use std::{
    io::{self, BufRead},
    sync::LazyLock,
};

use super::{
    BulkReply, SAVE_CHARACTER, SaveOutcome, Store, decimal, invalid_input, invalid_response,
    read_bulk, read_line, read_save_outcome,
};

#[cfg(test)]
mod tests;

const PAGE: u32 = 64;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(in crate::realm) struct SojScope {
    pub expansion: bool,
    pub ladder: bool,
    pub hardcore: bool,
}

/// Assign a unique ID before the first attempt and keep all three fields stable on retry.
/// The first contribution to a cycle selects its threshold for the entire partition.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::realm) struct SojSale {
    pub id: u128,
    pub weight: u32,
    pub threshold: u32,
}

/// The raw number of sales and number of thresholds crossed through this sale, in one scope.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::realm) struct SojCursor {
    pub sold: u32,
    pub epoch: u32,
}

impl SojSale {
    pub(super) fn args(self) -> io::Result<[String; 3]> {
        if self.weight == 0 || self.threshold == 0 {
            return Err(invalid_input("sale weight and threshold must be positive"));
        }
        Ok([
            format!("id:{:032x}", self.id),
            self.weight.to_string(),
            self.threshold.to_string(),
        ])
    }
}

// Use the ordinary save script as a function inside the same EVAL. Its false/error
// replies must leave the ledger untouched. Only a successful save returns a string.
static SAVE_WITH_SOJ: LazyLock<Vec<u8>> = LazyLock::new(|| {
    [
        b"local function save_character()\n".as_slice(),
        SAVE_CHARACTER,
        b"end\n",
        SALE,
    ]
    .concat()
});
#[cfg(test)]
static SUBMIT: LazyLock<Vec<u8>> =
    LazyLock::new(|| [b"local save_character = nil\n".as_slice(), SALE].concat());

// Both commands end with the ledger key and three sale arguments. Keep all ledger
// arithmetic and HSET validation ahead of the first write. Lua errors do not roll back.
const SALE: &[u8] = br#"
local key = KEYS[#KEYS]
local id, weight, threshold = unpack(ARGV, #ARGV - 2)
local terms = weight .. ':' .. threshold .. ':'
local receipt = redis.call('HGET', key, id)
if receipt and not save_character then
    if string.sub(receipt, 1, #terms) ~= terms then
        return redis.error_reply('conflicting sale')
    end
    return string.sub(receipt, #terms + 1)
end

local limit = 4294967295
local function pair(value)
    if not value then return nil, nil end
    local a, b = string.match(value, '^(%d+):(%d+)$')
    if not a or tostring(tonumber(a)) ~= a or tostring(tonumber(b)) ~= b then
        return nil, nil
    end
    return tonumber(a), tonumber(b)
end
local sold, epoch, progress, target = 0, 0, 0, 0
local head = redis.call('HGET', key, 'head')
if head then
    sold, epoch = pair(head)
    progress, target = pair(redis.call('HGET', key, 'cycle'))
    if not sold or sold == 0 or sold > limit or not epoch or epoch > limit
        or not progress or not target or target > limit
        or (progress == 0 and target ~= 0) or (progress > 0 and progress >= target)
        or redis.call('HGET', key, tostring(sold)) ~= tostring(epoch) then
        return redis.error_reply('invalid sale ledger')
    end
elseif redis.call('HLEN', key) ~= 0 then
    return redis.error_reply('missing sale head')
end

-- Keep the existing id receipt readable by standalone submitters. A separate field
-- binds that receipt to the seller and both save images without retaining save blobs.
local binding = 'save:' .. id
local function fingerprint(value)
    return redis.sha1hex(ARGV[3] .. ':' .. ARGV[1] .. ':' .. redis.sha1hex(ARGV[5])
        .. ':' .. redis.sha1hex(ARGV[4]) .. ':' .. value)
end
if save_character then
    local revision = redis.call('GET', KEYS[2])
    if receipt then
        if revision ~= ARGV[6] or string.sub(receipt, 1, #terms) ~= terms
            or redis.call('HGET', key, binding) ~= fingerprint(receipt)
            or redis.call('GET', KEYS[1]) ~= ARGV[4] then
            return false
        end
        local n, e = pair(string.sub(receipt, #terms + 1))
        if not n or n == 0 or n > sold or e > epoch
            or redis.call('HGET', key, tostring(n)) ~= tostring(e) then
            return redis.error_reply('invalid sale receipt')
        end
        return revision
    end
    -- First writes share the ordinary save fence, including version zero for a
    -- cache entry without a revision key. The save must match byte for byte.
end
if redis.call('HGET', key, binding) then
    return redis.error_reply('missing sale receipt')
end

local proposal = tonumber(threshold)
progress = progress + tonumber(weight)
if target == 0 then target = proposal end
if progress >= target then
    epoch = epoch + 1
    progress = progress - target
    -- Excess weight starts the next cycle with this sale's proposal.
    target = proposal
    epoch = epoch + math.floor(progress / target)
    progress = progress % target
end
if progress == 0 then target = 0 end
sold = sold + 1
if sold > limit or epoch > limit then
    return redis.error_reply('sale counter exhausted')
end
if redis.call('HGET', key, tostring(sold)) then
    return redis.error_reply('sale sequence already exists')
end
local cursor = sold .. ':' .. epoch
local write = {'HSET', key, 'head', cursor, 'cycle', progress .. ':' .. target,
               id, terms .. cursor, tostring(sold), tostring(epoch)}
local result = cursor
if save_character then
    table.insert(write, binding)
    table.insert(write, fingerprint(terms .. cursor))
    if redis.acl_check_cmd and not redis.acl_check_cmd(unpack(write)) then
        return redis.error_reply('insufficient sale permissions')
    end
    result = save_character()
    if type(result) ~= 'string' then return result end
end
redis.call(unpack(write))
return result
"#;

impl Store {
    pub(super) fn soj_key(&self, scope: SojScope) -> String {
        let partition = (u8::from(scope.expansion) << 2)
            | (u8::from(scope.ladder) << 1)
            | u8::from(scope.hardcore);
        #[cfg(test)]
        if let Some(namespace) = &self.soj_test_namespace {
            return format!("{namespace}:{partition}");
        }
        format!("realmd:soj:{partition}")
    }

    /// Enroll a new game at the current head. Only later sales can arm this game.
    pub(in crate::realm) fn soj_enroll(&mut self, scope: SojScope) -> io::Result<SojCursor> {
        let key = self.soj_key(scope);
        self.command(&[b"HGET", key.as_bytes(), b"head"], |reader| {
            Ok(read_cursor(reader)?.unwrap_or(SojCursor { sold: 0, epoch: 0 }))
        })
    }

    /// Returns the original receipt even if later sales have committed. Advance a game's
    /// cursor through polling only, since another server may have submitted intervening sales.
    #[cfg(test)]
    pub(in crate::realm) fn soj_submit(
        &mut self,
        scope: SojScope,
        sale: SojSale,
    ) -> io::Result<SojCursor> {
        let [id, weight, threshold] = sale.args()?;
        let key = self.soj_key(scope);
        self.command(
            &[
                b"EVAL",
                &SUBMIT,
                b"1",
                key.as_bytes(),
                id.as_bytes(),
                weight.as_bytes(),
                threshold.as_bytes(),
            ],
            |reader| read_cursor(reader)?.ok_or_else(invalid_response),
        )
    }

    /// Commit the seller and sale together. Retry the identical request after a lost
    /// reply. Subscribers still learn of this sale only through the ordered poll.
    /// Even identical bytes must consume a revision so a rival session cannot sell
    /// against the same original. Only the matching receipt can acknowledge a retry.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::realm) fn save_character_with_soj(
        &mut self,
        account: &[u8],
        character: &[u8],
        expected_revision: u64,
        original: &[u8],
        snapshot: &[u8],
        scope: SojScope,
        sale: SojSale,
    ) -> io::Result<SaveOutcome> {
        let request =
            self.save_request(account, character, expected_revision, original, snapshot)?;
        let [id, weight, threshold] = sale.args()?;
        let key = self.soj_key(scope);
        self.command(
            &[
                b"EVAL",
                &SAVE_WITH_SOJ,
                b"5",
                &request.blob_key,
                &request.revision_key,
                &request.character_index,
                b"realmd:dirty",
                key.as_bytes(),
                request.revision.as_bytes(),
                request.character,
                &request.dirty_member,
                request.snapshot,
                request.original,
                request.next_revision.to_string().as_bytes(),
                id.as_bytes(),
                weight.as_bytes(),
                threshold.as_bytes(),
            ],
            |reader| read_save_outcome(reader, request.next_revision),
        )
    }

    /// Read at most one page after the game's last applied sale. Idle polls read only the
    /// head. The numbered fields are immutable, so concurrent appends cannot shift the page.
    pub(in crate::realm) fn soj_poll(
        &mut self,
        scope: SojScope,
        after: SojCursor,
    ) -> io::Result<Vec<SojCursor>> {
        let head = self.soj_enroll(scope)?;
        if after == head {
            return Ok(Vec::new());
        }
        if after.sold >= head.sold
            || after.epoch > head.epoch
            || (after.sold == 0 && after.epoch != 0)
        {
            return Err(invalid_response());
        }
        let key = self.soj_key(scope);
        let through = head.sold.min(after.sold.saturating_add(PAGE));
        // Include the previous epoch to check continuity when a reader resumes.
        let fields: Vec<_> = (after.sold.max(1)..=through)
            .map(|n| n.to_string())
            .collect();
        let mut args: Vec<&[u8]> = vec![b"HMGET", key.as_bytes()];
        args.extend(fields.iter().map(String::as_bytes));
        self.command(&args, |reader| read_page(reader, after, head, through))
    }
}

fn number(bytes: &[u8]) -> io::Result<u32> {
    u32::try_from(decimal(bytes)?).map_err(|_| invalid_response())
}

fn read_cursor(reader: &mut dyn BufRead) -> io::Result<Option<SojCursor>> {
    match read_bulk(reader, 21)? {
        BulkReply::Nil => Ok(None),
        BulkReply::Bytes(bytes) => {
            let mut fields = bytes.split(|&byte| byte == b':');
            let sold = number(fields.next().ok_or_else(invalid_response)?)?;
            let epoch = number(fields.next().ok_or_else(invalid_response)?)?;
            if sold == 0 || fields.next().is_some() {
                return Err(invalid_response());
            }
            Ok(Some(SojCursor { sold, epoch }))
        }
        BulkReply::Oversized => Err(invalid_response()),
    }
}

fn read_page(
    reader: &mut dyn BufRead,
    after: SojCursor,
    head: SojCursor,
    through: u32,
) -> io::Result<Vec<SojCursor>> {
    let first = after.sold.max(1);
    if read_line(reader)? != format!("*{}", through - first + 1).as_bytes() {
        return Err(invalid_response());
    }
    let mut page = Vec::with_capacity((through - after.sold) as usize);
    let mut previous = after.epoch;
    for sold in first..=through {
        let BulkReply::Bytes(bytes) = read_bulk(reader, 10)? else {
            return Err(invalid_response());
        };
        let epoch = number(&bytes)?;
        if epoch < previous
            || epoch > head.epoch
            || (sold == after.sold && epoch != after.epoch)
            || (sold == head.sold && epoch != head.epoch)
        {
            return Err(invalid_response());
        }
        if sold > after.sold {
            page.push(SojCursor { sold, epoch });
        }
        previous = epoch;
    }
    Ok(page)
}
