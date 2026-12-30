//! Written by `sdo` from the files in `routes/`. What is changed here is lost.

use ::askamastar::RouterExt as _;

#[path = "routes"]
pub mod __root {
    #[path = "__root.rs"]
    mod __file;
    pub use __file::*;
}

#[path = "routes"]
pub mod _signed_in {
    #[path = "_signed-in.rs"]
    mod __file;
    pub use __file::*;

    #[path = "_signed-in"]
    pub mod _writer {
        #[path = "_writer.rs"]
        mod __file;
        pub use __file::*;

        #[path = "_writer"]
        pub mod _admin {
            #[path = "_admin.rs"]
            mod __file;
            pub use __file::*;

            #[path = "_admin"]
            pub mod accounts {
                #[path = "accounts.rs"]
                mod __file;
                pub use __file::*;
            }
        }

        #[path = "_writer"]
        pub mod albums {
            #[path = "albums.rs"]
            mod __file;
            pub use __file::*;

            #[path = "albums"]
            pub mod id {
                #[path = "$id.rs"]
                mod __file;
                pub use __file::*;

                #[path = "$id"]
                pub mod shares {
                    #[path = "shares.rs"]
                    mod __file;
                    pub use __file::*;
                }
            }
        }

        #[path = "_writer"]
        pub mod cameras {
            #[path = "cameras.rs"]
            mod __file;
            pub use __file::*;
        }

        #[path = "_writer"]
        pub mod library {
            #[path = "library.rs"]
            mod __file;
            pub use __file::*;
        }

        #[path = "_writer"]
        pub mod photos {
            #[path = "photos.rs"]
            mod __file;
            pub use __file::*;

            #[path = "photos/-tile.rs"]
            pub mod _tile;

            #[path = "photos"]
            pub mod id {
                #[path = "$id.rs"]
                mod __file;
                pub use __file::*;

                #[path = "$id"]
                pub mod map {
                    #[path = "map.rs"]
                    mod __file;
                    pub use __file::*;
                }

                #[path = "$id"]
                pub mod shares {
                    #[path = "shares.rs"]
                    mod __file;
                    pub use __file::*;
                }
            }

            #[path = "photos"]
            pub mod mover {
                #[path = "mover.rs"]
                mod __file;
                pub use __file::*;
            }
        }

        #[path = "_writer"]
        pub mod shares {
            #[path = "shares"]
            pub mod id {
                #[path = "$id.rs"]
                mod __file;
                pub use __file::*;
            }
        }

        #[path = "_writer"]
        pub mod trash {
            #[path = "trash.rs"]
            mod __file;
            pub use __file::*;
        }
    }

    #[path = "_signed-in"]
    pub mod account {
        #[path = "account.rs"]
        mod __file;
        pub use __file::*;

        #[path = "account/-two_step.rs"]
        pub mod _two_step;
    }
}

#[path = "routes"]
pub mod albums {
    #[path = "albums"]
    pub mod id {
        #[path = "$id.rs"]
        mod __file;
        pub use __file::*;

        #[path = "$id/-grid.rs"]
        pub mod _grid;
    }
}

#[path = "routes"]
pub mod index {
    #[path = "index.rs"]
    mod __file;
    pub use __file::*;
}

#[rustfmt::skip]
pub fn router(state: &__root::Context) -> ::axum::Router<__root::Context> {
    ::axum::Router::new()
        .page::<index::Albums>()                                          // GET  /
        .merge(_signed_in::layer(::axum::Router::new()
            .page::<_signed_in::account::Account>()                       // GET  /account
            .handle(_signed_in::account::change_password)                 // POST /account/password
            .handle(_signed_in::account::_two_step::begin_app)            // POST /account/two-step/app
            .handle(_signed_in::account::_two_step::confirm_app)          // POST /account/two-step/app/confirm
            .handle(_signed_in::account::_two_step::remove_app)           // POST /account/two-step/app/remove
            .handle(_signed_in::account::_two_step::new_codes)            // POST /account/two-step/codes
            .handle(_signed_in::account::_two_step::add_key)              // POST /account/two-step/keys
            .handle(_signed_in::account::_two_step::begin_key)            // POST /account/two-step/keys/begin
            .handle(_signed_in::account::_two_step::remove_key)           // POST /account/two-step/keys/{id}/remove
            .handle(_signed_in::account::_two_step::open)                 // POST /account/two-step/open
            .merge(_signed_in::_writer::layer(::axum::Router::new()
                .handle(_signed_in::_writer::albums::create)              // POST /albums
                .handle(_signed_in::_writer::albums::id::cover_chosen)    // POST /albums/{id}/cover
                .handle(_signed_in::_writer::albums::id::cover)           // POST /albums/{id}/cover/{photo}
                .handle(_signed_in::_writer::albums::id::delete)          // POST /albums/{id}/delete
                .handle(_signed_in::_writer::albums::id::remove_chosen)   // POST /albums/{id}/remove
                .handle(_signed_in::_writer::albums::id::remove_one)      // POST /albums/{id}/remove/{photo}
                .handle(_signed_in::_writer::albums::id::shares::share_album)  // POST /albums/{id}/shares
                .page::<_signed_in::_writer::cameras::Cameras>()          // GET  /cameras
                .handle(_signed_in::_writer::cameras::pair)               // POST /cameras
                .handle(_signed_in::_writer::cameras::unpair)             // POST /cameras/{id}/unpair
                .page::<_signed_in::_writer::library::Library>()          // GET  /library
                .handle(_signed_in::_writer::photos::move_photos)         // POST /photos/move
                .handle(_signed_in::_writer::photos::mover::mover)        // GET  /photos/mover
                .handle(_signed_in::_writer::photos::trash_chosen)        // POST /photos/trash
                .handle(_signed_in::_writer::photos::id::again)           // POST /photos/{id}/again
                .handle(_signed_in::_writer::photos::id::map::show_maps)  // POST /photos/{id}/map
                .handle(_signed_in::_writer::photos::id::map::hide_maps)  // POST /photos/{id}/map/hide
                .handle(_signed_in::_writer::photos::id::shares::share_photo)  // POST /photos/{id}/shares
                .handle(_signed_in::_writer::photos::id::trash_one)       // POST /photos/{id}/trash
                .handle(_signed_in::_writer::photos::id::view)            // GET  /photos/{id}/view
                .handle(_signed_in::_writer::shares::id::end)             // POST /shares/{id}/end
                .page::<_signed_in::_writer::trash::Trash>()              // GET  /trash
                .handle(_signed_in::_writer::trash::purge)                // POST /trash/delete
                .handle(_signed_in::_writer::trash::restore)              // POST /trash/restore
                .merge(_signed_in::_writer::_admin::layer(::axum::Router::new()
                    .page::<_signed_in::_writer::_admin::accounts::Accounts>()  // GET  /accounts
                    .handle(_signed_in::_writer::_admin::accounts::create)  // POST /accounts
                    .handle(_signed_in::_writer::_admin::accounts::delete)  // POST /accounts/{id}/delete
                    .handle(_signed_in::_writer::_admin::accounts::invite)  // POST /accounts/{id}/invite
                    .handle(_signed_in::_writer::_admin::accounts::reset)  // POST /accounts/{id}/reset
                    .handle(_signed_in::_writer::_admin::accounts::set_role)  // POST /accounts/{id}/role
                    .handle(_signed_in::_writer::_admin::accounts::two_step_off)  // POST /accounts/{id}/two-step/off
                ))
            ))
        , state))
        .merge(albums::id::layer(::axum::Router::new()
            .page::<albums::id::Album>()                                  // GET  /albums/{id}
        , state))
}
