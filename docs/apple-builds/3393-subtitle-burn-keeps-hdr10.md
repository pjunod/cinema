# Keep HDR10 when a subtitle is drawn into the picture

Issue: #3393

Image and styled subtitles can now be turned on while the server sends an HDR10
encode. The server draws them at normal SDR brightness and the picture stays
HDR10. The app allows it only when the server says it can, and still refuses
over Dolby Vision, HLG, a copied picture or the original file.
