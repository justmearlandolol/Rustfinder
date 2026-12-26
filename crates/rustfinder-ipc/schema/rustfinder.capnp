# RustFinder IPC — Cap'n Proto schema (migration target).
#
# The locked architecture specifies Cap'n Proto (zero-copy) over a Unix socket.
# v1 ships postcard framing with the identical message shapes (see
# crates/rustfinder-ipc/src/protocol.rs) because `capnpc` code generation is not
# available in every build environment. This schema is the contract to migrate
# to: generate bindings with `capnpc -o rust:rustfinder.capnp` and swap the codec
# in framing.rs; daemon/CLI/GUI dispatch code stays structurally the same.
#
# RPC-style note: the current transport is request/response framing on one
# connection. With Cap'n Proto this maps naturally onto a single interface
# capability with one method per Request variant.

$Cxx.namespace("rustfinder_ipc");

struct Entry {
  path @0 :Text;
  name @1 :Text;
  size @2 :UInt64;
  mtimeNs @3 :Int64;
  kind @4 :UInt8;      # rustfinder_core::fs::Kind code
  tags @5 :UInt8;      # 7-bit TagSet mask
}

struct Hit {
  docId @0 :UInt32;
  score @1 :UInt32;
  entry @2 :Entry;
}

struct Preview {
  entry @0 :Entry;
  width @1 :UInt32;    # 0 = unknown (video probing TBD)
  height @2 :UInt32;
}

struct Request {
  union {
    ping @0 :Void;
    listDir @1 :group {
      path @6 :Text;
    }
    search @2 :group {
      query @7 :Text;
      limit @8 :UInt32;
    }
    getThumb @3 :group {
      path @9 :Text;
      width @10 :UInt32;
    }
    setTag @4 :group {
      path @11 :Text;
      mask @12 :UInt8;
    }
    preview @5 :group {
      path @13 :Text;
    }
    stats @14 :Void;
    reindex @15 :group {
      root @16 :Text;  # empty = keep current root
    }
    watch @17 :group {
      path @18 :Text;
    }
  }
}

struct Response {
  union {
    pong @0 :group {
      protocol @9 :UInt32;
      version @10 :Text;
    }
    entries @1 :group {
      items @11 :List(Entry);
    }
    searchHits @2 :group {
      items @12 :List(Hit);
    }
    thumb @3 :group {
      width @13 :UInt32;
      height @14 :UInt32;
      data @15 :Data;  # PNG bytes
    }
    preview @4 :Preview;
    stats @5 :group {
      docs @16 :UInt32;
      terms @17 :UInt32;
    }
    tagged @6 :Void;
    subscribed @7 :Void;
    error @8 :group {
      message @18 :Text;
    }
  }
}
