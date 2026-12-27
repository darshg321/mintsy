// Eight multipliers with settings drawn from SEED; the lower three of each side are cascaded.
module noise(input clk, output reg [127:0] r);
  initial r = 0;
  always @(posedge clk) r <= {r[126:0], ~(r[127] ^ r[125] ^ r[100] ^ r[98])} ^ {r[77:0], 50'd0} ^ 128'h9e3779b97f4a7c15f39cc0605cedc835;
endmodule

// a cascade only exists between neighbours, so every multiplier has its place
`define MAC(PLACE) (* BEL = PLACE *) \
    SB_MAC16 #(.NEG_TRIGGER(1'b0), .A_REG(S[0]), .B_REG(S[1]), .C_REG(S[2]), .D_REG(S[3]), \
      .TOP_8x8_MULT_REG(S[4]), .BOT_8x8_MULT_REG(S[5]), .PIPELINE_16x16_MULT_REG1(S[6]), .PIPELINE_16x16_MULT_REG2(S[7]), \
      .TOPOUTPUT_SELECT(S[9:8]), .TOPADDSUB_LOWERINPUT(S[11:10]), .TOPADDSUB_UPPERINPUT(S[12]), .TOPADDSUB_CARRYSELECT(S[14:13]), \
      .BOTOUTPUT_SELECT(S[16:15]), .BOTADDSUB_LOWERINPUT(LOWER), .BOTADDSUB_UPPERINPUT(S[19]), .BOTADDSUB_CARRYSELECT(CARRY), \
      .MODE_8x8(S[22]), .A_SIGNED(S[23]), .B_SIGNED(S[24])) m \
      (.CLK(clk), .CE(r[64] | ctl[0]), .A(a), .B(b), .C(c), .D(d), \
       .AHOLD(r[71]), .BHOLD(r[72]), .CHOLD(r[73]), .DHOLD(r[74]), \
       .IRSTTOP(rare & r[75] & ctl[1]), .IRSTBOT(rare & r[76] & ctl[1]), .ORSTTOP(rare & r[77] & ctl[2]), .ORSTBOT(rare & r[78] & ctl[2]), \
       .OLOADTOP(rare & r[79]), .OLOADBOT(rare & r[80]), .ADDSUBTOP(r[81] & ctl[3]), .ADDSUBBOT(r[82] & ctl[3]), \
       .OHOLDTOP(r[83] & ctl[4]), .OHOLDBOT(r[84] & ctl[4]), .CI(r[85]), .ACCUMCI(ci), .SIGNEXTIN(si), \
       .O(q[i]), .CO(co[i]), .ACCUMCO(aco[i]), .SIGNEXTOUT(sx[i]));

module top(input clk, input [4:0] ctl, output [15:0] o);
  parameter [31:0] SEED = 1;
  function [31:0] mix(input [31:0] x); reg [31:0] y; begin
    y = x * 32'h9e3779b1; y = y ^ (y >> 15); y = y * 32'h85ebca77; y = y ^ (y >> 13); y = y * 32'hc2b2ae3d; mix = y ^ (y >> 16);
  end endfunction
  wire [127:0] r;
  noise n(clk, r);
  wire [31:0] q [0:7]; wire [7:0] co; wire [7:0] aco; wire [7:0] sx;
  genvar i;
  generate for (i = 0; i < 8; i = i + 1) begin : g
    localparam [31:0] S = mix(SEED * 8 + i);
    wire [15:0] a = r[15:0] ^ {i[2:0], 13'd0}, b = r[31:16], c = r[47:32], d = r[63:48];
    // resets and loads are rare, holds are not
    wire rare = &r[70:67];
    // the first of a cascade has no neighbour to listen to
    localparam FIRST = i == 0 || i == 3 || i == 6 || i == 7;
    localparam [1:0] CARRY = FIRST && S[21:20] == 2 ? 2'd3 : S[21:20], LOWER = FIRST && S[18:17] == 3 ? 2'd2 : S[18:17];
    wire ci, si;
    if (FIRST) assign {ci, si} = 2'b0; else assign {ci, si} = {aco[i-1], sx[i-1]};
    case (i)
      0: begin `MAC("X0/Y5/mac16_0") end
      1: begin `MAC("X0/Y10/mac16_0") end
      2: begin `MAC("X0/Y15/mac16_0") end
      3: begin `MAC("X25/Y5/mac16_0") end
      4: begin `MAC("X25/Y10/mac16_0") end
      5: begin `MAC("X25/Y15/mac16_0") end
      6: begin `MAC("X0/Y23/mac16_0") end
      7: begin `MAC("X25/Y23/mac16_0") end
    endcase
  end endgenerate
  // one bit of each multiplier per output, chosen by noise
  genvar b;
  generate for (b = 0; b < 16; b = b + 1) begin : h
    wire [7:0] column;
    for (i = 0; i < 8; i = i + 1) assign column[i] = (r[90 + i] ? q[i][b] : q[i][b + 16]) & r[100 + i];
    assign o[b] = ^column ^ (b < 8 ? co[b % 8] : 1'b0);
  end endgenerate
endmodule
