"""Convert Cinema's parsed FEL mapping to the reference composer input."""


def params_text(meta):
    hd, mp = meta['header'], meta['mapping']
    if mp['num_x_partitions'] != 1 or mp['num_y_partitions'] != 1 or mp['nlq_method_idc'] != 0:
        raise ValueError('FEL reference needs single-partition LINEAR_DZ mapping')
    out = ['frc1', hd['coef_log2_denom'], hd['bl_bit_depth'], hd['el_bit_depth'],
           hd['vdr_bit_depth'], hd['disable_residual_flag']]
    for curve in mp['curves']:
        out += [len(curve['pivots']), *curve['pivots']]
        for piece in curve['pieces']:
            # RPU field -> CCM 001 parameter (reading R9): mapping_idc,
            # poly_order = poly_order_minus1 + 1, fp poly coefficients.
            c = list(piece['poly_coef']) + [0] * (3 - len(piece['poly_coef']))
            if piece['mapping_idc'] == 0:
                out += [0, piece['poly_order'], *c[:3], 1, 0] + [0] * 21
            else:
                # mmr_order = mmr_order_minus1 + 1; fp coefficients [order][7].
                if piece['mapping_idc'] != 1 or 'mmr_coef' not in piece:
                    raise ValueError('FEL reference needs the captured coefficients for MMR mapping')
                out += [1, 1, 0, 0, 0, piece['mmr_order'], piece['mmr_constant'], *piece['mmr_coef']]
        out += [curve['nlq_offset'], curve['slope'], curve['threshold'], curve['vdr_in_max']]
    return ' '.join(map(str, out)) + '\n'
